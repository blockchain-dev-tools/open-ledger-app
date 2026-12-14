//! EIP-712 V1 streaming parser, local EIP-712 hasher, and SafeTx clear-signing.
//!
//! Implements the official `LedgerHQ/app-ethereum` EIP-712 V1 APDU protocol:
//! - `E0 1A` (`INS_EIP712_SEND_STRUCT_DEF`, `src/apdu_constants.h` @ app-ethereum):
//!   - `P1=0x00, P2=0x00`: Struct name (ASCII)
//!   - `P1=0x00, P2=0xFF`: Struct field (`TypeDesc` + optional custom name / type size / array levels + key name)
//! - `E0 1C` (`INS_EIP712_SEND_STRUCT_IMPL`, `src/apdu_constants.h` @ app-ethereum):
//!   - `P1=0x00, P2=0x00`: Root struct name (`EIP712Domain` first, then primaryType)
//!   - `P1=0x00, P2=0x0F`: Array length (`1 byte`)
//!   - `P1=0x00|0x01, P2=0xFF`: Struct field value (first chunk carries 2-byte BE length; `P1=0x01` partial, `P1=0x00` complete)
//! - `E0 1E` (`INS_EIP712_SEND_FILTERING`, `src/apdu_constants.h` @ app-ethereum):
//!   - Optional host display filtering; accepted as no-op (`90 00`) during an active V1 session so hosts
//!     that push CAL filter descriptors do not fail, while device-side clear-signing remains authoritative.
//! - `E0 0C` (`INS_SIGN_EIP712`, `P1=0x00, P2=0x01`):
//!   - Payload is `[path]` only; device recomputes `domainSeparator` and `structHash` locally via `HostCrypto::keccak256`.

use std::collections::{BTreeSet, HashSet};

use chain_app_api::{
    Curve, DerivationScheme, Field, FieldValue, HostCrypto, NetworkId, OperationKind, ParseStatus,
    ReviewAction, ReviewDocument, ReviewRequest, ReviewSection, Risk, RiskLevel, RiskSource,
    SignOperation, SignPlan, SignScheme,
};

use crate::{
    bytes_to_decimal, checksum_hex, decode_contract_call, hex_lower, is_zero_address,
    safe_chain_profile, sw, unknown_selector_risk, Apdu, RISK_DELEGATECALL, RISK_SAFE_GAS_REFUND,
};

// ── Official Ledger `app-ethereum` EIP-712 V1 constants ─────────────────

pub const INS_EIP712_STRUCT_DEF: u8 = 0x1A;
pub const INS_EIP712_STRUCT_IMPL: u8 = 0x1C;
pub const INS_EIP712_FILTERING: u8 = 0x1E;

pub const P1_COMPLETE: u8 = 0x00;
pub const P1_PARTIAL: u8 = 0x01;

pub const P2_DEF_NAME: u8 = 0x00;
pub const P2_DEF_FIELD: u8 = 0xFF;

pub const P2_IMPL_ROOT: u8 = 0x00;
pub const P2_IMPL_ARRAY: u8 = 0x0F;
pub const P2_IMPL_FIELD: u8 = 0xFF;

const TYPE_ARRAY_MASK: u8 = 0x80;
const TYPE_SIZE_MASK: u8 = 0x40;
const TYPE_MASK: u8 = 0x0F;

const TYPE_CUSTOM: u8 = 0;
const TYPE_SOL_INT: u8 = 1;
const TYPE_SOL_UINT: u8 = 2;
const TYPE_SOL_ADDRESS: u8 = 3;
const TYPE_SOL_BOOL: u8 = 4;
const TYPE_SOL_STRING: u8 = 5;
const TYPE_SOL_BYTES_FIX: u8 = 6;
const TYPE_SOL_BYTES_DYN: u8 = 7;

const ARRAY_DYNAMIC: u8 = 0x00;
const ARRAY_FIXED: u8 = 0x01;

// ── Resource bounds (WASM / embedded safety) ────────────────────────────

const MAX_STRUCTS: usize = 32;
const MAX_FIELDS_PER_STRUCT: usize = 32;
const MAX_ARRAY_LEVELS: usize = 8;
const MAX_NESTING_DEPTH: usize = 16;
const MAX_NAME_LEN: usize = 64;
const MAX_FIELD_BYTES: usize = 16 * 1024;
const MAX_TOTAL_BYTES: usize = 32 * 1024;

// ── Schema types ────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BaseType {
    Custom(String),
    Int(u8),
    Uint(u8),
    Address,
    Bool,
    String,
    FixBytes(u8),
    DynBytes,
}

impl BaseType {
    fn solidity_name(&self) -> String {
        match self {
            Self::Custom(name) => name.clone(),
            Self::Int(sz) => format!("int{}", u16::from(*sz) * 8),
            Self::Uint(sz) => format!("uint{}", u16::from(*sz) * 8),
            Self::Address => "address".into(),
            Self::Bool => "bool".into(),
            Self::String => "string".into(),
            Self::FixBytes(sz) => format!("bytes{sz}"),
            Self::DynBytes => "bytes".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArrayLevel {
    Dynamic,
    Fixed(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldDef {
    pub base: BaseType,
    pub arrays: Vec<ArrayLevel>,
    pub name: String,
}

impl FieldDef {
    fn solidity_type(&self) -> String {
        let mut out = self.base.solidity_name();
        for level in &self.arrays {
            match level {
                ArrayLevel::Dynamic => out.push_str("[]"),
                ArrayLevel::Fixed(n) => out.push_str(&format!("[{n}]")),
            }
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructDef {
    pub name: String,
    pub fields: Vec<FieldDef>,
}

// ── Populated value tree ────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct StructValue {
    pub struct_name: String,
    pub fields: Vec<(String, Value)>,
}

#[derive(Clone, Debug)]
pub enum Value {
    Primitive { base: BaseType, raw: Vec<u8> },
    Struct(StructValue),
    Array(Vec<Value>),
}

/// Complete EIP-712 V1 payload ready for local hashing and review generation.
#[derive(Clone, Debug)]
pub struct Eip712Data {
    pub defs: Vec<StructDef>,
    pub domain: StructValue,
    pub message: StructValue,
}

// ── Streaming state machine ─────────────────────────────────────────────

enum BuildFrame {
    Struct {
        def_idx: usize,
        next_field: usize,
        fields: Vec<(String, Value)>,
    },
    Array {
        base: BaseType,
        /// Remaining nested array levels *inside* each element of this array.
        inner_arrays: Vec<ArrayLevel>,
        expected_len: usize,
        elements: Vec<Value>,
    },
}

struct PartialField {
    declared_len: usize,
    buf: Vec<u8>,
}

#[derive(Default)]
pub struct Eip712Session {
    defs: Vec<StructDef>,
    impl_started: bool,
    stack: Vec<BuildFrame>,
    partial: Option<PartialField>,
    total_bytes: usize,
    domain: Option<StructValue>,
    message: Option<StructValue>,
}

impl Eip712Session {
    pub fn new() -> Self {
        Self::default()
    }

    /// Handle `E0 1A` (`EIP712_SEND_STRUCT_DEFINITION`).
    pub fn handle_struct_def(&mut self, apdu: &Apdu) -> Result<(), u16> {
        if apdu.p1 != P1_COMPLETE {
            return Err(sw::WRONG_P1_P2);
        }
        match apdu.p2 {
            P2_DEF_NAME => {
                // Starting definitions after an implementation already began resets into a new session.
                if self.impl_started {
                    *self = Self::new();
                }
                let name = parse_ascii_name(&apdu.data).ok_or(sw::WRONG_DATA)?;
                if self.defs.len() >= MAX_STRUCTS || self.defs.iter().any(|d| d.name == name) {
                    return Err(sw::WRONG_DATA);
                }
                self.defs.push(StructDef {
                    name,
                    fields: Vec::new(),
                });
                Ok(())
            }
            P2_DEF_FIELD => {
                if self.impl_started {
                    return Err(sw::WRONG_DATA);
                }
                let current = self.defs.last_mut().ok_or(sw::WRONG_DATA)?;
                if current.fields.len() >= MAX_FIELDS_PER_STRUCT {
                    return Err(sw::WRONG_DATA);
                }
                let field = parse_field_def(&apdu.data).ok_or(sw::WRONG_DATA)?;
                if current.fields.iter().any(|f| f.name == field.name) {
                    return Err(sw::WRONG_DATA);
                }
                current.fields.push(field);
                Ok(())
            }
            _ => Err(sw::WRONG_P1_P2),
        }
    }

    /// Handle `E0 1C` (`EIP712_SEND_STRUCT_IMPLEMENTATION`).
    pub fn handle_struct_impl(&mut self, apdu: &Apdu) -> Result<(), u16> {
        if self.defs.is_empty() {
            return Err(sw::WRONG_DATA);
        }
        match apdu.p2 {
            P2_IMPL_ROOT => {
                if apdu.p1 != P1_COMPLETE {
                    return Err(sw::WRONG_P1_P2);
                }
                if !self.stack.is_empty() || self.partial.is_some() {
                    return Err(sw::WRONG_DATA);
                }
                let root_name = parse_ascii_name(&apdu.data).ok_or(sw::WRONG_DATA)?;
                let def_idx = self
                    .defs
                    .iter()
                    .position(|d| d.name == root_name)
                    .ok_or(sw::WRONG_DATA)?;

                if root_name == "EIP712Domain" {
                    if self.domain.is_some() {
                        return Err(sw::WRONG_DATA);
                    }
                } else if self.domain.is_none() || self.message.is_some() {
                    return Err(sw::WRONG_DATA);
                }

                self.impl_started = true;
                self.stack.push(BuildFrame::Struct {
                    def_idx,
                    next_field: 0,
                    fields: Vec::new(),
                });
                self.advance_after_push()?;
                Ok(())
            }
            P2_IMPL_ARRAY => {
                if apdu.p1 != P1_COMPLETE {
                    return Err(sw::WRONG_P1_P2);
                }
                if self.partial.is_some() || apdu.data.len() != 1 {
                    return Err(sw::WRONG_DATA);
                }
                let count = apdu.data[0] as usize;
                let (base, arrays) = self.next_expected_type().ok_or(sw::WRONG_DATA)?;
                let first_level = arrays.first().cloned().ok_or(sw::WRONG_DATA)?;
                if let ArrayLevel::Fixed(expected) = first_level {
                    if count != expected as usize {
                        return Err(sw::WRONG_DATA);
                    }
                }
                if self.stack.len() >= MAX_NESTING_DEPTH {
                    return Err(sw::WRONG_DATA);
                }
                self.stack.push(BuildFrame::Array {
                    base,
                    inner_arrays: arrays[1..].to_vec(),
                    expected_len: count,
                    elements: Vec::with_capacity(count),
                });
                self.advance_after_push()?;
                Ok(())
            }
            P2_IMPL_FIELD => {
                if apdu.p1 != P1_COMPLETE && apdu.p1 != P1_PARTIAL {
                    return Err(sw::WRONG_P1_P2);
                }
                if self.stack.is_empty() {
                    return Err(sw::WRONG_DATA);
                }
                let bytes = match self.partial.take() {
                    None => {
                        if apdu.data.len() < 2 {
                            return Err(sw::WRONG_DATA);
                        }
                        let declared_len =
                            u16::from_be_bytes([apdu.data[0], apdu.data[1]]) as usize;
                        let chunk = &apdu.data[2..];
                        if declared_len > MAX_FIELD_BYTES
                            || chunk.len() > declared_len
                            || self.total_bytes.saturating_add(declared_len) > MAX_TOTAL_BYTES
                        {
                            return Err(sw::WRONG_DATA);
                        }
                        let mut buf = Vec::with_capacity(declared_len);
                        buf.extend_from_slice(chunk);
                        if apdu.p1 == P1_PARTIAL {
                            self.partial = Some(PartialField { declared_len, buf });
                            return Ok(());
                        }
                        if buf.len() != declared_len {
                            return Err(sw::WRONG_DATA);
                        }
                        self.total_bytes = self.total_bytes.saturating_add(declared_len);
                        buf
                    }
                    Some(mut partial) => {
                        if partial.buf.len() + apdu.data.len() > partial.declared_len {
                            return Err(sw::WRONG_DATA);
                        }
                        partial.buf.extend_from_slice(&apdu.data);
                        if apdu.p1 == P1_PARTIAL {
                            self.partial = Some(partial);
                            return Ok(());
                        }
                        if partial.buf.len() != partial.declared_len {
                            return Err(sw::WRONG_DATA);
                        }
                        self.total_bytes = self.total_bytes.saturating_add(partial.declared_len);
                        partial.buf
                    }
                };

                let (base, arrays) = self.next_expected_type().ok_or(sw::WRONG_DATA)?;
                if !arrays.is_empty() || matches!(base, BaseType::Custom(_)) {
                    return Err(sw::WRONG_DATA);
                }
                validate_primitive_bytes(&base, &bytes)?;
                self.push_value(Value::Primitive { base, raw: bytes })?;
                Ok(())
            }
            _ => Err(sw::WRONG_P1_P2),
        }
    }

    /// Handle `E0 1E` (`EIP712_SEND_FILTERING`). Accepted as no-op when a V1 session is active.
    pub fn handle_filtering(&self, _apdu: &Apdu) -> Result<(), u16> {
        Ok(())
    }

    /// Consume the completed session when `E0 0C P2=0x01` arrives.
    pub fn finish(self) -> Result<Eip712Data, u16> {
        if !self.stack.is_empty() || self.partial.is_some() {
            return Err(sw::WRONG_DATA);
        }
        let domain = self.domain.ok_or(sw::WRONG_DATA)?;
        let message = self.message.ok_or(sw::WRONG_DATA)?;
        Ok(Eip712Data {
            defs: self.defs,
            domain,
            message,
        })
    }

    /// Returns the expected `(BaseType, remaining ArrayLevels)` for the current cursor.
    fn next_expected_type(&self) -> Option<(BaseType, Vec<ArrayLevel>)> {
        match self.stack.last()? {
            BuildFrame::Struct {
                def_idx,
                next_field,
                ..
            } => {
                let field = self.defs.get(*def_idx)?.fields.get(*next_field)?;
                Some((field.base.clone(), field.arrays.clone()))
            }
            BuildFrame::Array {
                base, inner_arrays, ..
            } => Some((base.clone(), inner_arrays.clone())),
        }
    }

    /// After pushing a Struct or Array frame (or finishing a value), pop any
    /// already-complete frames (e.g. 0-length array or 0-field struct) and
    /// auto-descend into non-array Custom struct fields.
    fn advance_after_push(&mut self) -> Result<(), u16> {
        loop {
            let completed = match self.stack.last() {
                Some(BuildFrame::Struct {
                    def_idx,
                    next_field,
                    ..
                }) => *next_field >= self.defs[*def_idx].fields.len(),
                Some(BuildFrame::Array {
                    expected_len,
                    elements,
                    ..
                }) => elements.len() >= *expected_len,
                None => return Ok(()),
            };

            if completed {
                let frame = self.stack.pop().ok_or(sw::WRONG_DATA)?;
                let value = match frame {
                    BuildFrame::Struct {
                        def_idx, fields, ..
                    } => Value::Struct(StructValue {
                        struct_name: self.defs[def_idx].name.clone(),
                        fields,
                    }),
                    BuildFrame::Array { elements, .. } => Value::Array(elements),
                };

                if self.stack.is_empty() {
                    let Value::Struct(root) = value else {
                        return Err(sw::WRONG_DATA);
                    };
                    if root.struct_name == "EIP712Domain" {
                        self.domain = Some(root);
                    } else {
                        self.message = Some(root);
                    }
                    return Ok(());
                }

                self.attach_to_parent(value)?;
                continue;
            }

            // If the next expected item is a non-array Custom struct, auto-descend into it.
            if let Some((BaseType::Custom(ref custom_name), ref arrays)) = self.next_expected_type()
            {
                if arrays.is_empty() {
                    if self.stack.len() >= MAX_NESTING_DEPTH {
                        return Err(sw::WRONG_DATA);
                    }
                    let def_idx = self
                        .defs
                        .iter()
                        .position(|d| &d.name == custom_name)
                        .ok_or(sw::WRONG_DATA)?;
                    self.stack.push(BuildFrame::Struct {
                        def_idx,
                        next_field: 0,
                        fields: Vec::new(),
                    });
                    continue;
                }
            }

            return Ok(());
        }
    }

    fn push_value(&mut self, value: Value) -> Result<(), u16> {
        self.attach_to_parent(value)?;
        self.advance_after_push()
    }

    fn attach_to_parent(&mut self, value: Value) -> Result<(), u16> {
        match self.stack.last_mut().ok_or(sw::WRONG_DATA)? {
            BuildFrame::Struct {
                def_idx,
                next_field,
                fields,
            } => {
                let field_name = self.defs[*def_idx]
                    .fields
                    .get(*next_field)
                    .ok_or(sw::WRONG_DATA)?
                    .name
                    .clone();
                fields.push((field_name, value));
                *next_field += 1;
                Ok(())
            }
            BuildFrame::Array {
                expected_len,
                elements,
                ..
            } => {
                if elements.len() >= *expected_len {
                    return Err(sw::WRONG_DATA);
                }
                elements.push(value);
                Ok(())
            }
        }
    }
}

// ── Parsing helpers ─────────────────────────────────────────────────────

fn parse_ascii_name(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_NAME_LEN {
        return None;
    }
    if !bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        return None;
    }
    String::from_utf8(bytes.to_vec()).ok()
}

fn parse_field_def(data: &[u8]) -> Option<FieldDef> {
    let mut cursor = 0usize;
    let type_desc = *data.get(cursor)?;
    cursor += 1;

    let is_array = (type_desc & TYPE_ARRAY_MASK) != 0;
    let has_type_size = (type_desc & TYPE_SIZE_MASK) != 0;
    let type_code = type_desc & TYPE_MASK;

    let base = match type_code {
        TYPE_CUSTOM => {
            if has_type_size {
                return None;
            }
            let len = *data.get(cursor)? as usize;
            cursor += 1;
            let name_bytes = data.get(cursor..cursor + len)?;
            cursor += len;
            BaseType::Custom(parse_ascii_name(name_bytes)?)
        }
        TYPE_SOL_INT => {
            if !has_type_size {
                return None;
            }
            let sz = *data.get(cursor)?;
            cursor += 1;
            if sz == 0 || sz > 32 {
                return None;
            }
            BaseType::Int(sz)
        }
        TYPE_SOL_UINT => {
            if !has_type_size {
                return None;
            }
            let sz = *data.get(cursor)?;
            cursor += 1;
            if sz == 0 || sz > 32 {
                return None;
            }
            BaseType::Uint(sz)
        }
        TYPE_SOL_ADDRESS => {
            if has_type_size {
                return None;
            }
            BaseType::Address
        }
        TYPE_SOL_BOOL => {
            if has_type_size {
                return None;
            }
            BaseType::Bool
        }
        TYPE_SOL_STRING => {
            if has_type_size {
                return None;
            }
            BaseType::String
        }
        TYPE_SOL_BYTES_FIX => {
            if !has_type_size {
                return None;
            }
            let sz = *data.get(cursor)?;
            cursor += 1;
            if sz == 0 || sz > 32 {
                return None;
            }
            BaseType::FixBytes(sz)
        }
        TYPE_SOL_BYTES_DYN => {
            if has_type_size {
                return None;
            }
            BaseType::DynBytes
        }
        _ => return None,
    };

    let mut arrays = Vec::new();
    if is_array {
        let levels = *data.get(cursor)? as usize;
        cursor += 1;
        if levels == 0 || levels > MAX_ARRAY_LEVELS {
            return None;
        }
        for _ in 0..levels {
            let kind = *data.get(cursor)?;
            cursor += 1;
            match kind {
                ARRAY_DYNAMIC => arrays.push(ArrayLevel::Dynamic),
                ARRAY_FIXED => {
                    let len = *data.get(cursor)?;
                    cursor += 1;
                    arrays.push(ArrayLevel::Fixed(len));
                }
                _ => return None,
            }
        }
    }

    let key_len = *data.get(cursor)? as usize;
    cursor += 1;
    let key_bytes = data.get(cursor..cursor + key_len)?;
    cursor += key_len;
    if cursor != data.len() {
        return None;
    }
    let name = parse_ascii_name(key_bytes)?;
    Some(FieldDef { base, arrays, name })
}

fn validate_primitive_bytes(base: &BaseType, raw: &[u8]) -> Result<(), u16> {
    match base {
        BaseType::Address => {
            if raw.len() != 20 {
                return Err(sw::WRONG_DATA);
            }
        }
        BaseType::Bool => {
            if raw.len() != 1 || (raw[0] != 0 && raw[0] != 1) {
                return Err(sw::WRONG_DATA);
            }
        }
        BaseType::Uint(sz) | BaseType::Int(sz) | BaseType::FixBytes(sz) => {
            if raw.len() > *sz as usize {
                return Err(sw::WRONG_DATA);
            }
        }
        BaseType::String | BaseType::DynBytes => {}
        BaseType::Custom(_) => return Err(sw::WRONG_DATA),
    }
    Ok(())
}

// ── Local EIP-712 hashing (uses HostCrypto::keccak256) ──────────────────

fn collect_dependencies(
    defs: &[StructDef],
    root_name: &str,
    visited: &mut HashSet<String>,
    deps: &mut BTreeSet<String>,
) -> Option<()> {
    let def = defs.iter().find(|d| d.name == root_name)?;
    for field in &def.fields {
        if let BaseType::Custom(ref dep_name) = field.base {
            if visited.insert(dep_name.clone()) {
                deps.insert(dep_name.clone());
                collect_dependencies(defs, dep_name, visited, deps)?;
            }
        }
    }
    Some(())
}

fn format_single_struct_type(def: &StructDef) -> String {
    let mut out = String::new();
    out.push_str(&def.name);
    out.push('(');
    for (idx, field) in def.fields.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&field.solidity_type());
        out.push(' ');
        out.push_str(&field.name);
    }
    out.push(')');
    out
}

pub fn encode_type(defs: &[StructDef], struct_name: &str) -> Option<String> {
    let primary = defs.iter().find(|d| d.name == struct_name)?;
    let mut visited = HashSet::new();
    visited.insert(struct_name.to_string());
    let mut deps = BTreeSet::new();
    collect_dependencies(defs, struct_name, &mut visited, &mut deps)?;

    let mut out = format_single_struct_type(primary);
    for dep_name in deps {
        let dep = defs.iter().find(|d| d.name == dep_name)?;
        out.push_str(&format_single_struct_type(dep));
    }
    Some(out)
}

fn encode_value_word(defs: &[StructDef], value: &Value, crypto: &dyn HostCrypto) -> Option<[u8; 32]> {
    match value {
        Value::Primitive { base, raw } => {
            let mut word = [0u8; 32];
            match base {
                BaseType::Address => {
                    if raw.len() != 20 {
                        return None;
                    }
                    word[12..].copy_from_slice(raw);
                    Some(word)
                }
                BaseType::Bool => {
                    if raw.len() != 1 {
                        return None;
                    }
                    word[31] = u8::from(raw[0] != 0);
                    Some(word)
                }
                BaseType::Uint(_) => {
                    if raw.len() > 32 {
                        return None;
                    }
                    word[32 - raw.len()..].copy_from_slice(raw);
                    Some(word)
                }
                BaseType::Int(_) => {
                    if raw.len() > 32 {
                        return None;
                    }
                    if !raw.is_empty() && (raw[0] & 0x80) != 0 {
                        word.fill(0xFF);
                    }
                    word[32 - raw.len()..].copy_from_slice(raw);
                    Some(word)
                }
                BaseType::FixBytes(_) => {
                    if raw.len() > 32 {
                        return None;
                    }
                    word[..raw.len()].copy_from_slice(raw);
                    Some(word)
                }
                BaseType::String | BaseType::DynBytes => Some(crypto.keccak256(raw)),
                BaseType::Custom(_) => None,
            }
        }
        Value::Struct(s) => hash_struct(defs, s, crypto),
        Value::Array(items) => {
            let mut buf = Vec::with_capacity(items.len() * 32);
            for item in items {
                buf.extend_from_slice(&encode_value_word(defs, item, crypto)?);
            }
            Some(crypto.keccak256(&buf))
        }
    }
}

pub fn hash_struct(
    defs: &[StructDef],
    value: &StructValue,
    crypto: &dyn HostCrypto,
) -> Option<[u8; 32]> {
    let encoded_type = encode_type(defs, &value.struct_name)?;
    let type_hash = crypto.keccak256(encoded_type.as_bytes());
    let mut encoded = Vec::with_capacity((1 + value.fields.len()) * 32);
    encoded.extend_from_slice(&type_hash);
    for (_, field_val) in &value.fields {
        encoded.extend_from_slice(&encode_value_word(defs, field_val, crypto)?);
    }
    Some(crypto.keccak256(&encoded))
}

// ── SafeTx extraction & clear-signing review ────────────────────────────

struct SafeTxFields {
    verifying_contract: [u8; 20],
    chain_id: Option<u64>,
    to: [u8; 20],
    value: Vec<u8>,
    data: Vec<u8>,
    operation: u8,
    gas_price: Vec<u8>,
    gas_token: [u8; 20],
    refund_receiver: [u8; 20],
    nonce: Vec<u8>,
}

fn find_field<'a>(s: &'a StructValue, name: &str) -> Option<&'a Value> {
    s.fields.iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

fn as_address(v: &Value) -> Option<[u8; 20]> {
    match v {
        Value::Primitive {
            base: BaseType::Address,
            raw,
        } if raw.len() == 20 => {
            let mut out = [0u8; 20];
            out.copy_from_slice(raw);
            Some(out)
        }
        _ => None,
    }
}

fn as_uint_bytes(v: &Value) -> Option<&[u8]> {
    match v {
        Value::Primitive {
            base: BaseType::Uint(_),
            raw,
        } => Some(raw),
        _ => None,
    }
}

fn as_dyn_bytes(v: &Value) -> Option<&[u8]> {
    match v {
        Value::Primitive {
            base: BaseType::DynBytes,
            raw,
        } => Some(raw),
        _ => None,
    }
}

fn bytes_to_u64(bytes: &[u8]) -> Option<u64> {
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    let significant = &bytes[start..];
    if significant.len() > 8 {
        return None;
    }
    let mut padded = [0u8; 8];
    padded[8 - significant.len()..].copy_from_slice(significant);
    Some(u64::from_be_bytes(padded))
}

fn is_zero_bytes(bytes: &[u8]) -> bool {
    bytes.iter().all(|&b| b == 0)
}

fn extract_safe_tx(data: &Eip712Data) -> Option<SafeTxFields> {
    if data.domain.struct_name != "EIP712Domain" || data.message.struct_name != "SafeTx" {
        return None;
    }
    if data.message.fields.len() != 10 {
        return None;
    }
    let verifying_contract = as_address(find_field(&data.domain, "verifyingContract")?)?;
    let chain_id = match find_field(&data.domain, "chainId") {
        Some(v) => Some(bytes_to_u64(as_uint_bytes(v)?)?),
        None => None,
    };

    let to = as_address(find_field(&data.message, "to")?)?;
    let value = as_uint_bytes(find_field(&data.message, "value")?)?.to_vec();
    let calldata = as_dyn_bytes(find_field(&data.message, "data")?)?.to_vec();
    let op_bytes = as_uint_bytes(find_field(&data.message, "operation")?)?;
    let operation = match bytes_to_u64(op_bytes)? {
        v if v <= u8::MAX as u64 => v as u8,
        _ => return None,
    };
    let _safe_tx_gas = as_uint_bytes(find_field(&data.message, "safeTxGas")?)?;
    let _base_gas = as_uint_bytes(find_field(&data.message, "baseGas")?)?;
    let gas_price = as_uint_bytes(find_field(&data.message, "gasPrice")?)?.to_vec();
    let gas_token = as_address(find_field(&data.message, "gasToken")?)?;
    let refund_receiver = as_address(find_field(&data.message, "refundReceiver")?)?;
    let nonce = as_uint_bytes(find_field(&data.message, "nonce")?)?.to_vec();

    Some(SafeTxFields {
        verifying_contract,
        chain_id,
        to,
        value,
        data: calldata,
        operation,
        gas_price,
        gas_token,
        refund_receiver,
        nonce,
    })
}

pub fn eip712_v1_review(
    address: &str,
    path: &[u32],
    data: &Eip712Data,
    crypto: &dyn HostCrypto,
) -> Option<ReviewRequest> {
    let domain_hash = hash_struct(&data.defs, &data.domain, crypto)?;
    let struct_hash = hash_struct(&data.defs, &data.message, crypto)?;

    let mut payload = Vec::with_capacity(66);
    payload.push(0x19);
    payload.push(0x01);
    payload.extend_from_slice(&domain_hash);
    payload.extend_from_slice(&struct_hash);
    let digest = crypto.keccak256(&payload);

    let sign_action = ReviewAction::Sign(SignPlan::single(SignOperation {
        operation_id: 1,
        derivation_scheme: DerivationScheme::Bip32Secp256k1,
        curve: Curve::Secp256k1,
        path: path.to_vec(),
        scheme: SignScheme::EcdsaPrehash {
            digest_len: 32,
            low_s: true,
        },
        input: digest.to_vec(),
        public_parameters: vec![("payload_hex".into(), payload)],
    }));

    if let Some(safe_tx) = extract_safe_tx(data) {
        return Some(safe_tx_review(
            address,
            &safe_tx,
            &domain_hash,
            &struct_hash,
            sign_action,
            crypto,
        ));
    }

    Some(generic_eip712_v1_review(
        address,
        data,
        &domain_hash,
        &struct_hash,
        sign_action,
        crypto,
    ))
}

fn safe_tx_review(
    address: &str,
    safe_tx: &SafeTxFields,
    domain_hash: &[u8; 32],
    struct_hash: &[u8; 32],
    action: ReviewAction,
    crypto: &dyn HostCrypto,
) -> ReviewRequest {
    let (network_name, native_symbol) = safe_tx
        .chain_id
        .and_then(safe_chain_profile)
        .map(|(net, sym, _)| (net.to_string(), sym.to_string()))
        .unwrap_or_else(|| ("Ethereum".to_string(), "ETH".to_string()));

    let mut fields = vec![
        Field {
            label_key: "review.field.safe_address".into(),
            value: FieldValue::Address {
                value: checksum_hex(&safe_tx.verifying_contract, crypto),
                network: network_name.clone(),
                role: "safe".into(),
            },
        },
        Field {
            label_key: "review.field.safe_to".into(),
            value: FieldValue::Address {
                value: checksum_hex(&safe_tx.to, crypto),
                network: network_name.clone(),
                role: "target".into(),
            },
        },
        Field {
            label_key: "review.field.safe_value".into(),
            value: FieldValue::Amount {
                raw: bytes_to_decimal(&safe_tx.value),
                decimals: 18,
                asset: native_symbol.clone(),
                ticker: Some(native_symbol),
            },
        },
        Field {
            label_key: "review.field.safe_operation".into(),
            value: FieldValue::Text {
                value: match safe_tx.operation {
                    0 => "Call".into(),
                    1 => "DelegateCall".into(),
                    other => format!("Unknown ({other})"),
                },
            },
        },
        Field {
            label_key: "review.field.nonce".into(),
            value: FieldValue::Text {
                value: bytes_to_decimal(&safe_tx.nonce),
            },
        },
    ];

    let mut risks = Vec::new();
    if safe_tx.operation == 1 {
        risks.push(Risk {
            code: RISK_DELEGATECALL.into(),
            severity: RiskLevel::Critical,
            parameters: vec![("operation".into(), "DelegateCall".into())],
            source: RiskSource::Module,
        });
    } else if safe_tx.operation != 0 {
        risks.push(Risk {
            code: RISK_DELEGATECALL.into(),
            severity: RiskLevel::Critical,
            parameters: vec![("operation".into(), format!("Unknown ({})", safe_tx.operation))],
            source: RiskSource::Module,
        });
    }

    let has_gas_refund = !is_zero_bytes(&safe_tx.gas_price)
        || !is_zero_address(&safe_tx.gas_token)
        || !is_zero_address(&safe_tx.refund_receiver);
    if has_gas_refund {
        let gas_price_dec = bytes_to_decimal(&safe_tx.gas_price);
        let gas_token_hex = checksum_hex(&safe_tx.gas_token, crypto);
        let refund_hex = checksum_hex(&safe_tx.refund_receiver, crypto);
        fields.push(Field {
            label_key: "review.field.safe_gas_price".into(),
            value: FieldValue::Text {
                value: gas_price_dec.clone(),
            },
        });
        fields.push(Field {
            label_key: "review.field.safe_gas_token".into(),
            value: FieldValue::Address {
                value: gas_token_hex.clone(),
                network: network_name.clone(),
                role: "gas_token".into(),
            },
        });
        fields.push(Field {
            label_key: "review.field.safe_refund_receiver".into(),
            value: FieldValue::Address {
                value: refund_hex.clone(),
                network: network_name.clone(),
                role: "refund_receiver".into(),
            },
        });
        risks.push(Risk {
            code: RISK_SAFE_GAS_REFUND.into(),
            severity: RiskLevel::Critical,
            parameters: vec![
                ("gasPrice".into(), gas_price_dec),
                ("gasToken".into(), gas_token_hex),
                ("refundReceiver".into(), refund_hex),
            ],
            source: RiskSource::Module,
        });
    }

    let mut parse_status = ParseStatus::Complete;
    match decode_contract_call(&safe_tx.data, crypto) {
        Some(call) => {
            fields.extend(call.fields);
            risks.extend(call.risks);
        }
        None if !safe_tx.data.is_empty() => {
            parse_status = ParseStatus::Partial;
            risks.push(unknown_selector_risk());
        }
        None => {}
    }

    if !safe_tx.data.is_empty() {
        fields.push(Field {
            label_key: "review.field.data".into(),
            value: FieldValue::Bytes {
                value: safe_tx.data.clone(),
            },
        });
    }

    fields.push(Field {
        label_key: "review.field.domain_hash".into(),
        value: FieldValue::Text {
            value: format!("0x{}", hex_lower(domain_hash)),
        },
    });
    fields.push(Field {
        label_key: "review.field.struct_hash".into(),
        value: FieldValue::Text {
            value: format!("0x{}", hex_lower(struct_hash)),
        },
    });

    ReviewRequest {
        document: ReviewDocument {
            operation: OperationKind::Message,
            network: NetworkId {
                name: network_name,
                chain_id: safe_tx.chain_id,
            },
            account: Some(format!("0x{address}")),
            sections: vec![ReviewSection {
                title_key: "review.section.safe_tx".into(),
                fields,
            }],
            risks,
            parse_status,
        },
        action,
    }
}

fn generic_eip712_v1_review(
    address: &str,
    data: &Eip712Data,
    domain_hash: &[u8; 32],
    struct_hash: &[u8; 32],
    action: ReviewAction,
    crypto: &dyn HostCrypto,
) -> ReviewRequest {
    let chain_id = find_field(&data.domain, "chainId")
        .and_then(as_uint_bytes)
        .and_then(bytes_to_u64);
    let mut fields = vec![Field {
        label_key: "review.field.primary_type".into(),
        value: FieldValue::Text {
            value: data.message.struct_name.clone(),
        },
    }];

    if let Some(Value::Primitive {
        base: BaseType::String,
        raw,
    }) = find_field(&data.domain, "name")
    {
        fields.push(Field {
            label_key: "review.field.domain_name".into(),
            value: FieldValue::Text {
                value: String::from_utf8_lossy(raw).into_owned(),
            },
        });
    }
    if let Some(contract) = find_field(&data.domain, "verifyingContract").and_then(as_address) {
        fields.push(Field {
            label_key: "review.field.verifying_contract".into(),
            value: FieldValue::Address {
                value: checksum_hex(&contract, crypto),
                network: "Ethereum".into(),
                role: "contract".into(),
            },
        });
    }

    flatten_struct_fields("", &data.message, &mut fields, 32, crypto);

    fields.push(Field {
        label_key: "review.field.domain_hash".into(),
        value: FieldValue::Text {
            value: format!("0x{}", hex_lower(domain_hash)),
        },
    });
    fields.push(Field {
        label_key: "review.field.struct_hash".into(),
        value: FieldValue::Text {
            value: format!("0x{}", hex_lower(struct_hash)),
        },
    });

    ReviewRequest {
        document: ReviewDocument {
            operation: OperationKind::Message,
            network: NetworkId {
                name: "Ethereum".into(),
                chain_id: chain_id.or(Some(1)),
            },
            account: Some(format!("0x{address}")),
            sections: vec![ReviewSection {
                title_key: "review.section.eip712".into(),
                fields,
            }],
            risks: vec![],
            parse_status: ParseStatus::Complete,
        },
        action,
    }
}

fn flatten_struct_fields(
    prefix: &str,
    s: &StructValue,
    out: &mut Vec<Field>,
    limit: usize,
    crypto: &dyn HostCrypto,
) {
    for (name, val) in &s.fields {
        if out.len() >= limit {
            return;
        }
        let key = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        match val {
            Value::Primitive { base, raw } => {
                let text = format_primitive(base, raw, crypto);
                out.push(Field {
                    label_key: format!("review.field.eip712.{key}"),
                    value: FieldValue::Text { value: text },
                });
            }
            Value::Struct(nested) => flatten_struct_fields(&key, nested, out, limit, crypto),
            Value::Array(items) => {
                out.push(Field {
                    label_key: format!("review.field.eip712.{key}"),
                    value: FieldValue::Text {
                        value: format!("[{} items]", items.len()),
                    },
                });
            }
        }
    }
}

fn format_primitive(base: &BaseType, raw: &[u8], crypto: &dyn HostCrypto) -> String {
    match base {
        BaseType::Address if raw.len() == 20 => {
            let mut addr = [0u8; 20];
            addr.copy_from_slice(raw);
            checksum_hex(&addr, crypto)
        }
        BaseType::Bool => {
            if raw.first().copied().unwrap_or(0) != 0 {
                "true".into()
            } else {
                "false".into()
            }
        }
        BaseType::Uint(_) => bytes_to_decimal(raw),
        BaseType::Int(_) => {
            if !raw.is_empty() && (raw[0] & 0x80) != 0 {
                // Two's complement magnitude: invert bits and add 1.
                let mut inv: Vec<u8> = raw.iter().map(|b| !b).collect();
                let mut carry = 1u16;
                for byte in inv.iter_mut().rev() {
                    let sum = *byte as u16 + carry;
                    *byte = sum as u8;
                    carry = sum >> 8;
                }
                format!("-{}", bytes_to_decimal(&inv))
            } else {
                bytes_to_decimal(raw)
            }
        }
        BaseType::String => String::from_utf8_lossy(raw).into_owned(),
        BaseType::FixBytes(_) | BaseType::DynBytes | BaseType::Address | BaseType::Custom(_) => {
            format!("0x{}", hex_lower(raw))
        }
    }
}
