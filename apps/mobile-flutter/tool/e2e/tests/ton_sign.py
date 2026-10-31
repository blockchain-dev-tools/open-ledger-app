#!/usr/bin/env python3
"""E2E：TON 地址 + v4r2 TransactionOrder 签名 —— 真机 + BLE host。

流程：清数据建固定钱包 → 开 BLE 广播 → OPEN_APP(TON) → `E0 03` 版本 →
`E0 05` 公钥（与独立 SLIP-10 派生比对）→ 分块发 `E0 06` 转账请求 →
设备弹确认页 → 点 Approve → host 收 `[64][sig][32][hash]` →
**用 `harness/ton.py` 独立重算 cell 表示哈希并验签**。

order hash 还钉住 `@ton/core` 0.63.1 对同一 cell 布局算出的常量：这条断言
曾在设备 `d1 = refs << 4` 的错误下失败过（详见 `harness/ton.py`）。
"""
from __future__ import annotations

import asyncio
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from harness import apdu, edsig, ton  # noqa: E402
from harness.apdu import SW_SUCCESS, parse_response  # noqa: E402
from harness.device import TEST_MNEMONIC  # noqa: E402
from harness.session import DeviceSession  # noqa: E402

VALUE_NANO = 1_000_000_000  # 1 TON
TO_HASH = bytes([0xAB]) * 32
SEQNO = 1
TIMEOUT = 0x6000_0000
BOUNCE = False
SEND_MODE = 3
# `@ton/ton` + `@ton/core` 0.63.1 对上述字段算出的表示哈希（链上唯一认可的值）。
PINNED_ORDER_HASH = "a3e6e1914e11de11eaa7b6f68d7671e81850896342dfab02dfc03d27cd1c091d"


async def run() -> int:
    expected_pub = edsig.derive_public_key(TEST_MNEMONIC, apdu.TON_PATH)
    expected_hash = ton.order_hash(SEQNO, TIMEOUT, VALUE_NANO, TO_HASH, BOUNCE, SEND_MODE)
    print(f"独立派生 TON 公钥: {expected_pub.hex()}")
    print(f"独立计算的 order hash: {expected_hash.hex()}")
    if expected_hash.hex() != PINNED_ORDER_HASH:
        print(f"[FAIL] 官方库常量不匹配：期望 {PINNED_ORDER_HASH}")
        return 1
    print("  ✓ 与 @ton/core 官方库常量一致")

    tx = ton.transfer_request(SEQNO, TIMEOUT, VALUE_NANO, TO_HASH, BOUNCE, SEND_MODE)
    apdus = apdu.ton_sign_transaction(tx)
    print(f"转账请求 {len(tx)}B（{len(apdus)} 个 APDU 块）")

    async with DeviceSession.start(fresh=True, chain_id="ethereum") as sess:
        with sess.ble_connected() as ble:
            print(f"BLE 已连接，设备 MTU={ble.get_mtu()}")

            _, sw = parse_response(ble.exchange(apdu.open_app("TON")))
            if sw != SW_SUCCESS:
                print(f"[FAIL] OPEN_APP(TON) SW={sw:04x}")
                return 1

            data, sw = parse_response(ble.exchange(apdu.ton_get_version()))
            if sw != SW_SUCCESS or len(data) != 3:
                print(f"[FAIL] TON GET_VERSION data={data.hex()} SW={sw:04x}")
                return 1
            print(f"  ✓ E0 03 版本 {data[0]}.{data[1]}.{data[2]}")

            data, sw = parse_response(ble.exchange(apdu.ton_get_public_key()))
            if sw != SW_SUCCESS:
                print(f"[FAIL] TON GET_PUBLIC_KEY SW={sw:04x}")
                return 1
            if data != expected_pub:
                print(f"[FAIL] 公钥不匹配：设备 {data.hex()} vs 独立 {expected_pub.hex()}")
                return 1
            print("  ✓ E0 05 公钥与独立 SLIP-10 派生一致")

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
            print("  ✓ 设备弹出 TON 签名确认页")

            await sess.app.settle(0.8)
            hit = await sess.app.tap_key("sign-approve")
            if not hit.startswith("TAPPED"):
                print(f"[FAIL] 点不到 Approve：{hit!r}")
                return 1

            data, sw = parse_response(ble.recv(timeout=20))
            if sw != SW_SUCCESS:
                print(f"[FAIL] 签名响应 SW={sw:04x}")
                return 1
            if len(data) != 1 + 64 + 1 + 32 or data[0] != 64 or data[65] != 32:
                print(f"[FAIL] 响应格式不符合 [64][sig][32][hash]: {data.hex()}")
                return 1
            signature = data[1:65]
            device_hash = data[66:]
            print(f"  设备 hash {device_hash.hex()}")
            if device_hash != expected_hash:
                print(f"[FAIL] order hash 不一致：独立 {expected_hash.hex()}")
                return 1
            print("  ✓ 设备 order hash 与独立 cell 哈希一致")

            edsig.verify(expected_pub, device_hash, signature)
            print("  ✓ 独立验签通过")

    print("[OK] ton_sign 通过")
    return 0


if __name__ == "__main__":
    sys.exit(asyncio.run(run()))
