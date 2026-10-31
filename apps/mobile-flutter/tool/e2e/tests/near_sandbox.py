#!/usr/bin/env python3
"""E2E：NEAR 在本机 sandbox 真链上的端到端验证（ADR-020）。

判定标准是**交易被 nearcore 执行并让 access key nonce 递增**，不是 host 自验签：

  T1  设备公钥 → 隐式账户 id（测试用 `sandbox_patch_state` 注入余额 +
      设备公钥的 full-access key）
  T2  设备对真链 `Transaction`（含 final 块哈希 / 下一个 nonce）签名 → 独立验签
  T3  `broadcast_tx_commit` 成功执行；access key nonce 前进到签名用的值
  T4  转账回执（receipt）在链上成功执行，无 Failure

为什么不连公共 testnet：本网络到 `rpc.testnet.near.org` / `helper.testnet.near.org`
不可达，near-faucet.io 也拒绝 64-hex 隐式账户；ADR-020 允许本机 `near-sandbox`。
sandbox 是真 nearcore 节点，签名/权限/nonce 规则与测试网完全相同。

注意块高推进速度：sandbox 约 1.6 块/秒，交易只在最近 100 块内有效（约 1 分钟），
所以块哈希必须在**设备签名前**才取，不能提前算好（会得到 `Expired`）。

运行：
    bash tool/e2e/run.sh near_sandbox
"""
from __future__ import annotations

import asyncio
import base64
import hashlib
import os
import pathlib
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from harness import apdu, edsig, nearsandbox  # noqa: E402
from harness.apdu import SW_SUCCESS, parse_response  # noqa: E402
from harness.base58x import encode as b58encode  # noqa: E402
from harness.device import TEST_MNEMONIC  # noqa: E402
from harness.session import DeviceSession  # noqa: E402

_ROOT = pathlib.Path(__file__).resolve().parents[5]  # 产品仓根
HOME = _ROOT / "tmp" / "near-home"

RECEIVER = nearsandbox.NODE_ACCOUNT  # 已存在的账户，转账一定走到真实执行路径
DEPOSIT = 1  # yoctoNEAR：只证明「链受理了这笔转账」，不做资金搬运


def borsh_string(value: str) -> bytes:
    raw = value.encode()
    return len(raw).to_bytes(4, "little") + raw


def transfer_tx(signer: str, receiver: str, public_key: bytes, nonce: int,
                block_hash: bytes) -> bytes:
    """单笔 Transfer 的最小 Borsh `Transaction`（与设备签名对象逐字节一致）。"""
    assert len(block_hash) == 32
    out = bytearray()
    out += borsh_string(signer)
    out += bytes([0]) + public_key  # PublicKey::ED25519
    out += nonce.to_bytes(8, "little")
    out += borsh_string(receiver)
    out += block_hash
    out += (1).to_bytes(4, "little")  # actions 数量
    out += bytes([3])  # Action::Transfer
    out += DEPOSIT.to_bytes(16, "little")
    return bytes(out)


async def run() -> int:
    expected_pub = edsig.derive_public_key(TEST_MNEMONIC, apdu.NEAR_PATH)
    implicit = expected_pub.hex()
    print(f"独立派生 NEAR 隐式账户: {implicit}")

    sandbox = nearsandbox.Sandbox.ensure(HOME)
    try:
        # ── T1：注入余额与设备公钥的访问权 ─────────────────────────────
        sandbox.patch_account(implicit, b58encode(expected_pub))
        account = sandbox.account(implicit, timeout=30)
        if account is None:
            print("[FAIL] sandbox 内查不到隐式账户（patch_state 未生效）")
            return 1
        print(f"  ✓ 隐式账户余额 {account['amount']} yoctoNEAR")

        async with DeviceSession.start(fresh=True, chain_id="ethereum") as sess:
            with sess.ble_connected() as ble:
                print(f"BLE 已连接，设备 MTU={ble.get_mtu()}")

                _, sw = parse_response(ble.exchange(apdu.open_app("NEAR")))
                if sw != SW_SUCCESS:
                    print(f"[FAIL] OPEN_APP(NEAR) SW={sw:04x}")
                    return 1

                data, sw = parse_response(ble.exchange(apdu.near_get_version()))
                if sw != SW_SUCCESS or len(data) != 3:
                    print(f"[FAIL] NEAR GET_VERSION data={data.hex()} SW={sw:04x}")
                    return 1
                print(f"  ✓ 80 06 版本 {data[0]}.{data[1]}.{data[2]}")

                data, sw = parse_response(ble.exchange(apdu.near_get_public_key()))
                if sw != SW_SUCCESS or data != expected_pub:
                    print(f"[FAIL] 公钥不匹配：设备 {data.hex()} vs 独立 {expected_pub.hex()}")
                    return 1
                print("  ✓ 80 04 公钥与独立派生一致（链上账户就是这个 hex）")

                # ── T2：紧贴签名前取链上上下文，避免 100 块有效期过期 ────
                # nonce 读乐观高度（final 会滞后，读到旧值会触发 InvalidNonce）；
                # 块哈希用 final（乐观块可能被跳过 → Expired）。
                key_nonce = sandbox.access_key_nonce(
                    implicit, b58encode(expected_pub), finality="optimistic")
                nonce = key_nonce + 1
                block_hash = sandbox.latest_block_hash()
                head = sandbox.head_height()
                print(f"  链上 access key nonce={key_nonce} → 本次用 {nonce}，"
                      f"final 块 {head} {block_hash.hex()[:16]}…")

                tx = transfer_tx(implicit, RECEIVER, expected_pub, nonce, block_hash)
                digest = hashlib.sha256(tx).digest()
                apdus = apdu.near_sign_transaction(tx)
                print(f"Borsh 交易 {len(tx)}B，digest {digest.hex()[:32]}…"
                      f"（{len(apdus)} 个 APDU 块）")

                ble.prepare_recv()
                for i, chunk in enumerate(apdus):
                    ble.send_raw(chunk)
                    if i < len(apdus) - 1:
                        _, sw = parse_response(ble.recv(timeout=10))
                        if sw != SW_SUCCESS:
                            print(f"[FAIL] 中间块 SW={sw:04x}")
                            return 1

                screens = await sess.app.wait_for_screen({"TransactionScreen"}, timeout=10)
                if "TransactionScreen" not in screens:
                    print(f"[FAIL] 未弹出签名确认页：{screens}")
                    return 1
                print("  ✓ 设备弹出 NEAR 签名确认页")
                await sess.app.settle(0.8)
                hit = await sess.app.tap_key("sign-approve")
                if not hit.startswith("TAPPED"):
                    print(f"[FAIL] 点不到 Approve：{hit!r}")
                    return 1

                signature, sw = parse_response(ble.recv(timeout=20))
                if sw != SW_SUCCESS or len(signature) != 64:
                    print(f"[FAIL] 签名响应 SW={sw:04x} len={len(signature)}")
                    return 1
                print(f"  签名 {signature.hex()[:32]}…")
                edsig.verify(expected_pub, digest, signature)
                print("  ✓ 独立验签通过（sha256(borsh tx)）")

            # ── T3/T4：广播 → 链上执行 → nonce 前进 ────────────────────
            signed = tx + bytes([0]) + signature  # Borsh SignedTransaction
            print(f"广播到本机 sandbox（broadcast_tx_commit，{len(signed)}B）…")
            outcome = sandbox.send_signed_tx(base64.b64encode(signed).decode())
            status = outcome.get("status") or {}
            if "Failure" in status:
                print(f"[FAIL] 链上执行失败：{status['Failure']}")
                return 1
            outcome_tx = outcome["transaction_outcome"]
            print(f"  ✓ 交易已进块 {outcome_tx['block_hash']}，tx {outcome_tx['id']}")

            # 交易所在块的状态是确定的；final 高度会滞后几秒，故两路都读。
            nonce_after = sandbox.access_key_nonce(
                implicit, b58encode(expected_pub), block_id=outcome_tx["block_hash"])
            if nonce_after != nonce:
                nonce_after = sandbox.access_key_nonce(
                    implicit, b58encode(expected_pub), timeout=30)
            if nonce_after != nonce:
                print(f"[FAIL] access key nonce 未前进：{nonce_after}（期望 {nonce}）")
                return 1
            print(f"  ✓ access key nonce 从 {key_nonce} 递增到 {nonce_after}")

            # T4：转账的回执（receipt）必须在链上成功执行；收款账户余额可能
            # 还要等 1–2 个块才在 final 高度可见，所以只做信息性输出。
            receipts = outcome.get("receipts_outcome") or []
            for receipt in receipts:
                if "Failure" in (receipt["outcome"].get("status") or {}):
                    print(f"[FAIL] 回执执行失败：{receipt['outcome']['status']}")
                    return 1
            print(f"  ✓ {len(receipts)} 个回执全部成功")

            receiver = sandbox.account(RECEIVER)
            print(f"  · 收款账户 {RECEIVER} 余额 {receiver['amount']} yoctoNEAR")
    finally:
        sandbox.close()

    print("[OK] near_sandbox 通过（设备签名的交易已被 nearcore 执行）")
    return 0


if __name__ == "__main__":
    sys.exit(asyncio.run(run()))
