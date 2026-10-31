#!/usr/bin/env python3
"""E2E：TON 测试网真链验证 —— 设备签名被 v4r2 合约接受（ADR-020）。

判定标准是**交易被链受理并让 seqno 递增**，不是设备与自研 host 互相自证：

  T1  设备公钥 → 官方库（`js/tonwallet.mjs`）算出的测试网地址与设备显示一致
  T2  设备算出的 order hash 与 `@ton/core` 重建的 v4r2 cell 哈希逐字节一致
  T3  设备签名 → 官方库组装外部消息 → `sendBoc` → seqno +1（合约验签通过）
  T4  未部署钱包（seqno 0）也能部署并完成第一笔转账（外部消息带 StateInit）

前置（可选，缺失时用例给出明确 BLOCKED 而不是假装通过）：

  - 设备地址在 TON 测试网有余额。用例会先调用 faucet（actonscan）；
    若返回 429（IP 配额），请稍后重跑或手工充值：
        <设备测试网地址>
    faucet: https://faucet.ton.org  （Network 选 testnet）

运行：
    bash tool/e2e/run.sh ton_testnet
"""
from __future__ import annotations

import asyncio
import json
import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from harness import apdu, edsig, ton  # noqa: E402
from harness.apdu import SW_SUCCESS, parse_response  # noqa: E402
from harness.device import TEST_MNEMONIC  # noqa: E402
from harness.session import DeviceSession  # noqa: E402

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
_ROOT = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
_TOOL = os.path.join(HERE, "js", "tonwallet.mjs")

# 转账金额：足够覆盖外部消息 + 转账费用，也让余额变化可见。
VALUE_NANO = 50_000_000  # 0.05 TON
SEND_MODE = 3  # PAY_GAS_SEPARATELY | IGNORE_FROZEN
BOUNCE = False  # 发给普通账户，回弹会白烧手续费
# 低于这个余额就认为「没充值过」。
MIN_BALANCE_NANO = 20_000_000

EXIT_BLOCKED = 3


def wallet_tool(payload: dict) -> dict:
    """调用官方库校验器（`@ton/ton`），stdin/stdout 各一个 JSON。"""
    proc = subprocess.run(
        ["node", _TOOL],
        input=json.dumps(payload),
        text=True,
        capture_output=True,
        cwd=_ROOT,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"tonwallet.mjs 失败: {proc.stderr.strip()}")
    return json.loads(proc.stdout)


def blocked(message: str) -> int:
    print()
    print("[BLOCKED] " + message)
    print("测试网用例未通过 —— 这是环境前置缺失，不是设备缺陷。")
    return EXIT_BLOCKED


async def read_public_key(ble) -> bytes:
    data, sw = parse_response(ble.exchange(apdu.ton_get_public_key()))
    if sw != SW_SUCCESS:
        raise RuntimeError(f"TON GET_PUBLIC_KEY SW={sw:04x}")
    return data


async def sign_on_device(sess, ble, tx: bytes) -> tuple[bytes, bytes]:
    """分块下发转账请求 → 确认页 → Approve → (signature, device_hash)。"""
    apdus = apdu.ton_sign_transaction(tx)
    ble.prepare_recv()
    for i, chunk in enumerate(apdus):
        ble.send_raw(chunk)
        if i < len(apdus) - 1:
            _, sw = parse_response(ble.recv(timeout=10))
            if sw != SW_SUCCESS:
                raise RuntimeError(f"中间块 SW={sw:04x}")

    screens = await sess.app.wait_for_screen({"TransactionScreen"}, timeout=10)
    if "TransactionScreen" not in screens:
        raise RuntimeError(f"未弹出签名确认页：{screens}")
    await sess.app.settle(0.8)
    hit = await sess.app.tap_key("sign-approve")
    if not hit.startswith("TAPPED"):
        raise RuntimeError(f"点不到 Approve：{hit!r}")

    data, sw = parse_response(ble.recv(timeout=20))
    if sw != SW_SUCCESS:
        raise RuntimeError(f"签名响应 SW={sw:04x}")
    if len(data) != 1 + 64 + 1 + 32 or data[0] != 64 or data[65] != 32:
        raise RuntimeError(f"响应格式不符合 [64][sig][32][hash]: {data.hex()}")
    return data[1:65], data[66:]


async def run() -> int:
    expected_pub = edsig.derive_public_key(TEST_MNEMONIC, apdu.TON_PATH)
    print(f"独立派生 TON 公钥: {expected_pub.hex()}")

    # ── 官方库先给出测试网地址（设备尚未连上也能作为充值入口） ──────────
    info = wallet_tool({"op": "address", "publicKey": expected_pub.hex()})
    address = info["testnet"]
    raw = info["raw"]
    print(f"官方库测试网地址: {address}")
    print(f"  raw {raw} · walletId {info['walletId']} · "
          f"余额 {info['balance']} nanoTON · seqno {info['seqno']}")

    # ── 充值（幂等：余额够就跳过） ──────────────────────────────────────
    balance = int(info["balance"])
    chain_seqno = info["seqno"]
    if balance < MIN_BALANCE_NANO:
        print("余额不足，尝试 faucet 充值…")
        fund = wallet_tool({"op": "fund", "address": address})
        print(f"  faucet status={fund['status']} difficulty={fund['difficulty']} "
              f"nonce={fund['nonce']}")
        if fund["status"] != 200:
            return blocked(
                f"faucet 充值失败（HTTP {fund['status']}: {fund['body'].strip()}）。"
                f"请稍后重跑，或手工给 {address} 充值后重跑本用例。"
            )
        # faucet 入账需要几秒；轮询余额，失败也要给出链上状态而不是直接放弃。
        for _ in range(15):
            await asyncio.sleep(2)
            info = wallet_tool({"op": "address", "publicKey": expected_pub.hex()})
            if int(info["balance"]) >= MIN_BALANCE_NANO:
                break
        balance = int(info["balance"])
        chain_seqno = info["seqno"]
        print(f"  充值后余额 {balance} nanoTON · seqno {chain_seqno}")
        if balance < MIN_BALANCE_NANO:
            return blocked(f"faucet 返回成功但 30s 内余额仍为 {balance} nanoTON。")

    seqno = chain_seqno or 0
    timeout = int(time.time()) + 180

    async with DeviceSession.start(fresh=True, chain_id="ethereum") as sess:
        with sess.ble_connected() as ble:
            print(f"BLE 已连接，设备 MTU={ble.get_mtu()}")
            _, sw = parse_response(ble.exchange(apdu.open_app("TON")))
            if sw != SW_SUCCESS:
                print(f"[FAIL] OPEN_APP(TON) SW={sw:04x}")
                return 1
            device_pub = await read_public_key(ble)
            if device_pub != expected_pub:
                print(f"[FAIL] 公钥不匹配：设备 {device_pub.hex()} vs 独立 {expected_pub.hex()}")
                return 1
            print("  ✓ 设备公钥与独立派生一致（官方库已据此算出上面那个地址）")

            # ── T2：设备 hash vs 官方库 hash ────────────────────────────
            args = {
                "publicKey": expected_pub.hex(),
                "seqno": seqno,
                "timeout": timeout,
                "value": str(VALUE_NANO),
                "dest": raw,
                "bounce": BOUNCE,
                "sendMode": SEND_MODE,
            }
            plan = wallet_tool({"op": "plan", **args})
            independent = ton.order_hash(seqno, timeout, VALUE_NANO, bytes.fromhex(raw.split(":")[1]),
                                         BOUNCE, SEND_MODE)
            if plan["orderHash"] != independent.hex():
                print(f"[FAIL] harness/ton.py 与官方库不一致：{independent.hex()} vs {plan['orderHash']}")
                return 1
            print(f"独立 order hash {plan['orderHash']}")

            tx = ton.transfer_request(seqno, timeout, VALUE_NANO,
                                      bytes.fromhex(raw.split(":")[1]), BOUNCE, SEND_MODE)
            signature, device_hash = await sign_on_device(sess, ble, tx)
            if device_hash.hex() != plan["orderHash"]:
                print(f"[FAIL] 设备 order hash 与官方库不一致：{device_hash.hex()}")
                return 1
            print("  ✓ 设备 order hash 与官方库逐字节一致")
            edsig.verify(device_pub, device_hash, signature)
            print("  ✓ 设备签名对 order hash 有效（本地验签）")

        # ── T3/T4：广播到测试网，等 seqno 递增 ────────────────────────
        print("广播到 TON 测试网（sendBoc）…")
        args["signature"] = signature.hex()
        sent = wallet_tool({"op": "send", **args})
        for key in ("ok", "status", "seqno", "balance", "reason"):
            if key in sent:
                print(f"  {key}: {sent[key]}")
        if not sent.get("ok"):
            print(f"[FAIL] 链上未确认：{sent.get('reason') or sent.get('body')}")
            return 1
        print(f"  ✓ seqno 从 {seqno} 递增到 {sent['seqno']}（v4r2 合约已验签并接受该交易）")

    print("[OK] ton_testnet 通过（设备签名的交易已在测试网链上生效）")
    return 0


if __name__ == "__main__":
    sys.exit(asyncio.run(run()))
