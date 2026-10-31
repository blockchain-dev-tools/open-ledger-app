#!/usr/bin/env node
/**
 * TON 测试网主机侧工具（**独立 E2E 校验器**，不是产品实现）。
 *
 * 目的：让「设备签名」接受一条**真链**检验，而不是设备与自研 host 互相自证。
 * 这里用 TON 官方库（`@ton/ton` / `@ton/core` / `@ton/crypto`）重建 v4r2
 * `TransactionOrder` cell、算出表示哈希、组装外部消息并广播到 TON testnet。
 *
 * 用法：stdin 读一个 JSON，stdout 回一个 JSON（与 `js/edverify.mjs` 一致）。
 *
 *   {"op":"address","publicKey":"<32B hex>"}
 *   {"op":"plan","publicKey":…,"seqno":1,"timeout":…,"value":"50000000","dest":"0:…","bounce":false,"sendMode":3}
 *   {"op":"send","publicKey":…,"signature":"<64B hex>", …同上}
 *   {"op":"fund","address":"<testnet 可读地址>"}
 *
 * 依赖：仓库根 `pnpm install`（`@ton/*` 只在 devDependencies）。
 */
import fs from 'node:fs';
import https from 'node:https';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { Address, beginCell, external, internal, storeMessage, storeMessageRelaxed } from '@ton/core';
import { WalletContractV4 } from '@ton/ton';

const TONCENTER = 'testnet.toncenter.com';
const FAUCET = 'faucet.ton.org';
const POW_WASM_URL = 'https://actonscan.com/assets/acton_faucet_pow_wasm_bg-DSxgRAH6.wasm';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const CACHE_DIR = path.resolve(HERE, '../../../../../tmp'); // 仓库根 tmp/（已忽略）

function request(host, reqPath, method = 'GET', body = null, headers = {}, binary = false) {
  return new Promise((resolve, reject) => {
    const req = https.request({ hostname: host, path: reqPath, method, headers }, (res) => {
      if (binary) {
        const chunks = [];
        res.on('data', (chunk) => chunks.push(chunk));
        res.on('end', () => resolve({ status: res.statusCode, bytes: Buffer.concat(chunks) }));
        return;
      }
      let data = '';
      res.on('data', (chunk) => (data += chunk));
      res.on('end', () => resolve({ status: res.statusCode, body: data }));
    });
    req.on('error', reject);
    if (body) req.write(body);
    req.end();
  });
}

async function api(method, reqPath, body = null) {
  const headers = { accept: 'application/json' };
  if (body) headers['content-type'] = 'application/json';
  const res = await request(TONCENTER, `/api/v2${reqPath}`, method, body ? JSON.stringify(body) : null, headers);
  let json = null;
  try {
    json = JSON.parse(res.body);
  } catch {
    json = null;
  }
  return { ...res, json };
}

async function balance(address) {
  const res = await api('GET', `/getAddressInformation?address=${encodeURIComponent(address)}`);
  if (res.status !== 200 || !res.json?.result) throw Error(`查询余额失败: ${res.status} ${res.body}`);
  return BigInt(res.json.result.balance);
}

async function seqno(address) {
  const res = await api('POST', '/runGetMethod', { address, method: 'seqno', stack: [] });
  if (res.status !== 200 || !res.json?.result) return null;
  // 未部署账户的调用是「失败」调用：exit_code != 0 时 stack 里是垃圾值
  // （实测 uninitialized 账户会回 0x14c97），必须当成 null，否则会把部署前的
  // 钱包误判成已部署并把目标 seqno 算错。
  if (res.json.result.exit_code !== 0) return null;
  const top = res.json.result.stack?.[0];
  if (!top) return null;
  return Number(BigInt(Array.isArray(top) ? top[1] : top.value));
}

function walletFor(publicKeyHex) {
  const publicKey = Buffer.from(publicKeyHex, 'hex');
  if (publicKey.length !== 32) throw Error('publicKey 必须是 32 字节 hex');
  return WalletContractV4.create({ workchain: 0, publicKey });
}

const testnetAddress = (wallet) => wallet.address.toString({ bounceable: false, testOnly: true });

// ── 与设备 `TxOrder` 逐字段对应的 v4r2 交易 ─────────────────────────────

function signingMessage(wallet, args) {
  const value = BigInt(args.value);
  if (value < 0n || value > ((1n << 120n) - 1n)) throw Error('value 超出 VarUInteger 16');
  const dest = Address.parseRaw(args.dest);
  if (dest.workChain !== 0) throw Error('只支持 workchain 0');
  const message = beginCell()
    .store(storeMessageRelaxed(internal({
      to: dest,
      value,
      bounce: Boolean(args.bounce),
      body: beginCell().endCell(),
    })))
    .endCell();
  return beginCell()
    .storeUint(wallet.walletId, 32) // subwallet_id (v4r2)
    .storeUint(Number(args.timeout), 32)
    .storeUint(Number(args.seqno), 32)
    .storeUint(0, 8) // op: simple order
    .storeUint(Number(args.sendMode), 8)
    .storeRef(message)
    .endCell();
}

const orderHash = (wallet, args) => signingMessage(wallet, args).hash(0);

// ── faucet（actonscan）的 PoW，wasm 缓存在忽略的 tmp/ 下 ────────────────

async function powSolver() {
  fs.mkdirSync(CACHE_DIR, { recursive: true });
  const wasmPath = path.join(CACHE_DIR, 'ton-faucet-pow.wasm');
  if (!fs.existsSync(wasmPath)) {
    const res = await request('actonscan.com', POW_WASM_URL.replace('https://actonscan.com', ''), 'GET', null, {}, true);
    if (res.status !== 200) throw Error(`PoW wasm 下载失败: ${res.status}`);
    fs.writeFileSync(wasmPath, res.bytes);
  }
  const wasm = fs.readFileSync(wasmPath);
  let instance;
  const imports = {
    wbg: {
      __wbindgen_init_externref_table() {
        const table = instance.exports.__wbindgen_externrefs;
        const grow = table.grow(4);
        table.set(0, undefined);
        table.set(grow + 0, undefined);
        table.set(grow + 1, null);
        table.set(grow + 2, true);
        table.set(grow + 3, false);
      },
      __wbindgen_cast_2241b6af4c4b2941(ptr, len) {
        return new TextDecoder().decode(new Uint8Array(instance.exports.memory.buffer, ptr, len));
      },
    },
  };
  instance = new WebAssembly.Instance(new WebAssembly.Module(wasm), imports);
  instance.exports.__wbindgen_start();
  return (challenge, difficulty, max) => {
    // challenge 是 **UTF-8 字符串**（hex 文本），不是解码后的字节。
    const bytes = Buffer.from(challenge, 'utf8');
    const ptr = instance.exports.__wbindgen_malloc(bytes.length, 1) >>> 0;
    new Uint8Array(instance.exports.memory.buffer, ptr, bytes.length).set(bytes);
    return instance.exports.find_nonce(ptr, bytes.length, difficulty, 0, max)[0];
  };
}

async function faucetClaim(address) {
  const uidPath = path.join(CACHE_DIR, 'ton-faucet-uid');
  fs.mkdirSync(CACHE_DIR, { recursive: true });
  let uid = '';
  try {
    uid = fs.readFileSync(uidPath, 'utf8').trim();
  } catch {
    // 首次运行：生成一个稳定的匿名设备 id（faucet 用它做配额）。
  }
  if (!uid) {
    uid = crypto.randomUUID();
    fs.writeFileSync(uidPath, uid);
  }
  const headers = {
    'content-type': 'application/json',
    'x-acton-client': 'actonscan/1.0.0',
    'x-device-uid': uid,
    origin: 'https://actonscan.com',
    referer: 'https://actonscan.com/faucet',
  };
  const challenge = await request(FAUCET, '/challenge', 'POST', JSON.stringify({ address, type: 1 }), headers);
  if (challenge.status !== 200) throw Error(`faucet challenge 失败: ${challenge.status} ${challenge.body}`);
  const data = JSON.parse(challenge.body);
  const solve = await powSolver();
  const nonce = solve(data.challenge, data.difficulty, data.max_nonce_attempts);
  const claim = await request(
    FAUCET,
    '/claim',
    'POST',
    JSON.stringify({ address, version: data.version, challenge: data.challenge, nonce, type: 1 }),
    headers,
  );
  return { status: claim.status, body: claim.body, difficulty: data.difficulty, nonce };
}

// ── 广播 + 链上确认 ────────────────────────────────────────────────────

async function broadcast(wallet, args) {
  const message = signingMessage(wallet, args);
  const signature = Buffer.from(args.signature, 'hex');
  if (signature.length !== 64) throw Error('signature 必须是 64 字节 hex');
  // 外部消息 body = signature(512 bit) 后紧跟 order cell 的**内联**内容（不是引用）。
  const body = beginCell().storeBuffer(signature).storeBuilder(message.asBuilder()).endCell();
  // seqno 0 = 钱包尚未部署，必须带 StateInit；之后只能发纯外部消息。
  const init = Number(args.seqno) === 0 ? wallet.init : null;
  const outer = external({ to: wallet.address, init, body });
  const boc = beginCell().store(storeMessage(outer)).endCell().toBoc().toString('base64');

  const res = await api('POST', '/sendBoc', { boc });
  const address = testnetAddress(wallet);
  if (res.status !== 200) {
    return { ok: false, status: res.status, body: res.body, address };
  }
  const target = Number(args.seqno) + 1;
  let last = null;
  for (let i = 0; i < 45; i++) {
    await new Promise((r) => setTimeout(r, 2000));
    last = await seqno(address);
    if (last !== null && last >= target) break;
  }
  const confirmed = last !== null && last >= target;
  return {
    ok: confirmed,
    status: res.status,
    seqno: last,
    balance: (await balance(address)).toString(),
    address,
    reason: confirmed ? '' : '90s 内未观察到 seqno 递增',
  };
}

async function main() {
  const input = JSON.parse(fs.readFileSync(0, 'utf8'));
  const wallet = input.publicKey ? walletFor(input.publicKey) : null;
  switch (input.op) {
    case 'address': {
      const address = testnetAddress(wallet);
      return {
        raw: wallet.address.toRawString(),
        testnet: address,
        walletId: wallet.walletId,
        balance: (await balance(address)).toString(),
        seqno: await seqno(address),
      };
    }
    case 'plan':
      return {
        orderHash: orderHash(wallet, input).toString('hex'),
        messageHash: signingMessage(wallet, input).refs[0].hash(0).toString('hex'),
      };
    case 'send':
      return broadcast(wallet, input);
    case 'fund':
      return faucetClaim(input.address);
    default:
      throw Error(`未知 op: ${input.op}`);
  }
}

main()
  .then((out) => process.stdout.write(`${JSON.stringify(out)}\n`))
  .catch((error) => {
    process.stderr.write(`${error.message}\n`);
    process.exit(1);
  });
