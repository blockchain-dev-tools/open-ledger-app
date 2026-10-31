"""TON v4r2 的独立参考实现（仅标准库）：cell 表示哈希 + `TransactionOrder` 构造。

刻意不复用设备侧 Rust 实现，保证 E2E 的「独立验证」成立。

表示哈希规则（原链 `DataCell::get_hash`）：

```text
repr = d1 · d2 · data · (depth × refs) · (hash × refs)
d1   = refs_count + exotic*8 + level_mask*32   # 普通 cell 只有 refs_count 落在低 3 位
d2   = ceil(bits/8) + floor(bits/8)
```

设备曾把 `refs_count` 写进高 4 位（`refs << 4`），得到的是链上不认的哈希 —— 带引用
的 order cell 签名因此必然失效；`js/tonwallet.mjs`（`@ton/core`）与
`tests/ton_testnet.py` 是这条规则的独立裁判。
"""
from __future__ import annotations

import hashlib

SUBWALLET_ID = 698_983_191


class Bits:
    """位级写入器；`finish` 用 `1` 补位到字节边界（TON 规则）。"""

    def __init__(self) -> None:
        self.bytes = bytearray()
        self.bit_len = 0

    def push_bit(self, bit: int) -> None:
        if self.bit_len % 8 == 0:
            self.bytes.append(0)
        if bit:
            self.bytes[self.bit_len // 8] |= 1 << (7 - self.bit_len % 8)
        self.bit_len += 1

    def push_uint(self, value: int, bits: int) -> None:
        for shift in reversed(range(bits)):
            self.push_bit((value >> shift) & 1)

    def push_bytes(self, raw: bytes) -> None:
        for byte in raw:
            self.push_uint(byte, 8)

    def finish(self) -> tuple[int, bytes]:
        bit_len = self.bit_len
        if bit_len % 8:
            self.push_bit(1)
            while self.bit_len % 8:
                self.push_bit(0)
        return bit_len, bytes(self.bytes)


def cell_hash(bits: int, data: bytes, refs: list[tuple[int, bytes]]) -> bytes:
    """`d1 · d2 · data · (depth × refs) · (hash × refs)`。"""
    d1 = len(refs)
    d2 = (bits // 8) * 2 + (1 if bits % 8 else 0)
    buf = bytes([d1, d2]) + data
    for depth, _ in refs:
        buf += depth.to_bytes(2, "big")
    for _, ref_hash in refs:
        buf += ref_hash
    return hashlib.sha256(buf).digest()


def value_bytes(amount: int) -> bytes:
    """VarUInteger 16 的最小大端字节。"""
    if amount == 0:
        return b""
    return amount.to_bytes((amount.bit_length() + 7) // 8, "big")


def message_cell(value_nano: int, to_hash: bytes, bounce: bool) -> tuple[int, bytes]:
    """内部消息 cell 的 (bits, data)：无 state-init、body 内联为空。"""
    if len(to_hash) != 32:
        raise ValueError("to_hash 必须是 32 字节")
    value = value_bytes(value_nano)
    if len(value) > 15:
        raise ValueError("金额超出 VarUInteger 16")
    message = Bits()
    message.push_bit(0)  # int_msg_info$0
    message.push_bit(1)  # ihr_disabled
    message.push_bit(bounce)
    message.push_bit(0)  # bounced
    message.push_uint(0, 2)  # src: addr_none
    message.push_uint(2, 2)  # dest: addr_std$10
    message.push_bit(0)  # anycast
    message.push_uint(0, 8)  # workchain
    message.push_bytes(to_hash)
    message.push_uint(len(value), 4)
    message.push_bytes(value)
    message.push_bit(0)  # extra currencies
    message.push_uint(0, 4)  # ihr_fee
    message.push_uint(0, 4)  # fwd_fee
    message.push_uint(0, 64)  # created_lt
    message.push_uint(0, 32)  # created_at
    message.push_bit(0)  # no state-init
    message.push_bit(0)  # body inline (empty)
    return message.finish()


def message_hash(value_nano: int, to_hash: bytes, bounce: bool) -> bytes:
    return cell_hash(*message_cell(value_nano, to_hash, bounce), [])


def order_hash(
    seqno: int,
    timeout: int,
    value_nano: int,
    to_hash: bytes,
    bounce: bool,
    send_mode: int,
) -> bytes:
    """v4r2 `TransactionOrder` cell 的表示哈希（设备签名对象）。"""
    order = Bits()
    order.push_uint(SUBWALLET_ID, 32)
    order.push_uint(timeout, 32)
    order.push_uint(seqno, 32)
    order.push_uint(0, 8)  # op: simple order
    order.push_uint(send_mode, 8)
    bits, data = order.finish()
    # 内部消息 cell 是叶子，深度 0。
    return cell_hash(bits, data, [(0, message_hash(value_nano, to_hash, bounce))])


def transfer_request(
    seqno: int,
    timeout: int,
    value_nano: int,
    to_hash: bytes,
    bounce: bool,
    send_mode: int,
) -> bytes:
    """`TRANSACTION.md` 的普通转账请求（无 state-init / payload / hints）。"""
    value = value_bytes(value_nano)
    if len(value) > 15:
        raise ValueError("金额超出 VarUInteger 16")
    out = bytearray([0x00])
    out += seqno.to_bytes(4, "big")
    out += timeout.to_bytes(4, "big")
    out += bytes([len(value)]) + value
    out += bytes([0x00])  # workchain
    out += to_hash
    out += bytes([0x01 if bounce else 0x00])
    out += bytes([send_mode])
    out += bytes([0x00, 0x00, 0x00])  # has_state_init / has_payload / has_hints
    return bytes(out)
