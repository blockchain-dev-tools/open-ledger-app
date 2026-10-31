"""本机 NEAR sandbox 的启动与 JSON-RPC 辅助（仅标准库）。

为什么不用公共 testnet：本网络到 `rpc.testnet.near.org` / `helper.testnet.near.org`
不可达，`rpc.testnet.fastnear.com` 虽可达但 faucet 拒绝 64-hex 隐式账户；
ADR-020 因此允许「用本机 near-sandbox 当真链」。sandbox 是真正的 nearcore 节点，
交易要被 runtime 执行、access key nonce 要递增 —— 判定标准与公共测试网一致。

设备侧隐式账户（账户 id = ed25519 公钥 hex）在本机节点上通过
`sandbox_patch_state` 注入余额与 full-access key；之后交易签名仍完全由设备产生，
本模块不参与任何签名。
"""
from __future__ import annotations

import json
import os
import pathlib
import shutil
import subprocess
import time
import urllib.error
import urllib.request

NODE_ACCOUNT = "test.near"
# 充值 10 NEAR（yoctoNEAR）。
PATCH_BALANCE = 10 * 10**24
PATCH_STORAGE_USAGE = 182


class RpcError(RuntimeError):
    pass


def rpc(url: str, method: str, params) -> dict:
    body = json.dumps({"jsonrpc": "2.0", "id": "open-ledger-e2e", "method": method, "params": params})
    req = urllib.request.Request(
        url, data=body.encode(), headers={"content-type": "application/json"}
    )
    try:
        raw = urllib.request.urlopen(req, timeout=15).read()
    except urllib.error.HTTPError as error:  # RPC 的错误也是 JSON 体
        raw = error.read()
    try:
        reply = json.loads(raw)
    except json.JSONDecodeError:
        raise RpcError(f"{method} 返回非 JSON：{raw[:200]!r}")
    if "error" in reply:
        raise RpcError(f"{method} 失败：{reply['error']}")
    return reply.get("result") or {}


def _binary() -> str:
    for candidate in (
        os.environ.get("NEAR_SANDBOX_BIN"),
        shutil.which("near-sandbox"),
        "/tmp/nearbin/near-sandbox-patched",
        "/tmp/nearbin/Darwin-x86_64/near-sandbox",
        str(pathlib.Path.home() / "near-sandbox" / "near-sandbox"),
    ):
        if candidate and os.access(candidate, os.X_OK):
            return candidate
    raise RuntimeError(
        "找不到 near-sandbox 可执行文件。下载（x86_64 macOS）：\n"
        "  curl -L -o /tmp/near-sandbox.tar.gz "
        "https://s3-us-west-1.amazonaws.com/build.nearprotocol.com/nearcore/Darwin-x86_64/2.13.4/near-sandbox.tar.gz\n"
        "  tar -xzf … && 放到 PATH 或设置 NEAR_SANDBOX_BIN。\n"
        "该二进制动态链接 liblzma.5（Homebrew xz）；缺库时可用\n"
        "  install_name_tool -change /usr/local/opt/xz/lib/liblzma.5.dylib /usr/lib/liblzma.5.dylib …\n"
        "指向 macOS 自带的那份并 `codesign --force -s -`。"
    )


class Sandbox:
    """本机 nearcore 节点；`ensure` 复用已在运行的同端口节点。"""

    def __init__(self, url: str, proc: subprocess.Popen | None, log_path: pathlib.Path) -> None:
        self.url = url
        self.proc = proc
        self.log_path = log_path

    @classmethod
    def ensure(cls, home: pathlib.Path, url: str = "http://127.0.0.1:3030") -> "Sandbox":
        log_path = home.parent / "near-sandbox.log"
        if cls._alive(url):
            print(f"  复用已在运行的 sandbox（{url}）")
            return cls(url, None, log_path)
        binary = _binary()
        home.mkdir(parents=True, exist_ok=True)
        if not (home / "genesis.json").exists():
            print(f"  初始化 sandbox home：{home}")
            subprocess.run([binary, "--home", str(home), "init"], check=True,
                           stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
        hostport = url.split("://", 1)[1]
        log = log_path.open("ab")
        proc = subprocess.Popen(
            [binary, "--home", str(home), "run", "--rpc-addr", hostport],
            stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
        )
        deadline = time.time() + 60
        while time.time() < deadline:
            if cls._alive(url):
                print(f"  sandbox 就绪：{url}（日志 {log_path}）")
                return cls(url, proc, log_path)
            if proc.poll() is not None:
                raise RuntimeError(f"sandbox 启动即退出，见 {log_path}")
            time.sleep(1)
        proc.terminate()
        raise RuntimeError(f"sandbox 60s 内未就绪，见 {log_path}")

    @staticmethod
    def _alive(url: str) -> bool:
        try:
            rpc(url, "status", [])
            return True
        except Exception:
            return False

    def close(self) -> None:
        if self.proc is None:
            return
        self.proc.terminate()
        try:
            self.proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.proc.kill()

    # ── 状态注入与查询 ──────────────────────────────────────────────────

    def patch_account(self, account_id: str, public_key_b58: str, amount: int = PATCH_BALANCE) -> None:
        """`Account` + `AccessKey` 两条记录：让隐式账户有余额、且设备公钥有全权。"""
        records = [
            {"Account": {"account_id": account_id, "account": {
                "amount": str(amount),
                "locked": "0",
                "code_hash": "11111111111111111111111111111111",
                "storage_usage": PATCH_STORAGE_USAGE,
                "storage_paid_at": 0,
            }}},
            {"AccessKey": {"account_id": account_id,
                           "public_key": f"ed25519:{public_key_b58}",
                           "access_key": {"nonce": 0, "permission": "FullAccess"}}},
        ]
        rpc(self.url, "sandbox_patch_state", {"records": records})

    def account(self, account_id: str, timeout: float = 0) -> dict | None:
        """查账户；`sandbox_patch_state` 要等下一个块才可见，故可轮询等待。"""
        deadline = time.time() + timeout
        while True:
            try:
                return rpc(self.url, "query", {
                    "request_type": "view_account", "finality": "final", "account_id": account_id})
            except RpcError:
                if time.time() >= deadline:
                    return None
                time.sleep(1)

    def access_key_nonce(self, account_id: str, public_key_b58: str,
                         block_id: str | None = None, finality: str = "final",
                         timeout: float = 0) -> int:
        """读 access key nonce；`timeout>0` 时轮询到值前进为止（final 有滞后）。"""
        def read() -> int:
            params = {"request_type": "view_access_key_list", "account_id": account_id}
            if block_id is not None:
                params["block_id"] = block_id
            else:
                params["finality"] = finality
            keys = rpc(self.url, "query", params)["keys"]
            for key in keys:
                if key["public_key"] == f"ed25519:{public_key_b58}":
                    return key["access_key"]["nonce"]
            raise RpcError(f"{account_id} 没有设备公钥的 access key")

        nonce = read()
        deadline = time.time() + timeout
        while timeout > 0 and time.time() < deadline:
            time.sleep(1)
            latest = read()
            if latest != nonce:
                return latest
        return nonce

    def latest_block_hash(self) -> bytes:
        """**final 高度**的块哈希（`status` 的 latest 是乐观块，可能被跳过 →
        `broadcast_tx_commit` 会报 `Expired`）。
        """
        block = rpc(self.url, "block", {"finality": "final"})["header"]
        return base58_decode(block["hash"])

    def head_height(self) -> int:
        return rpc(self.url, "status", [])["sync_info"]["latest_block_height"]

    def send_signed_tx(self, signed_b64: str) -> dict:
        return rpc(self.url, "broadcast_tx_commit", [signed_b64])


def base58_decode(value: str) -> bytes:
    """裸 base58 解码（与 `harness/base58x.py` 的编码器对称，仅标准库）。"""
    from harness.base58x import _ALPHABET  # noqa: SLF001 —— 保持同一字母表

    number = 0
    for char in value:
        number = number * 58 + _ALPHABET.index(char)
    pad = len(value) - len(value.lstrip("1"))
    body = number.to_bytes((number.bit_length() + 7) // 8, "big") if number else b""
    return b"\x00" * pad + body
