//! Reads the shape of a GGUF model from its header: architecture, layer
//! count, attention heads, context length and experts. The auto-config sizes
//! weights, KV cache and offload from this. Only the key/value section is
//! read; tensor data is never touched. The tokenizer's vocabulary is hashed
//! so a draft model is only paired with a model that tokenizes the same.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

/// What the auto-config needs from a GGUF header.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GgufMeta {
    pub arch: String,
    pub block_count: u32,
    pub context_length: u32,
    pub embedding_length: u32,
    pub head_count: u32,
    /// The largest per-layer KV head count.
    pub head_count_kv: u32,
    pub key_length: u32,
    pub value_length: u32,
    /// Zero for a dense model.
    pub expert_count: u32,
    pub file_mb: u64,
    /// SHA-256 of `tokenizer.ggml.model` and every `tokenizer.ggml.tokens`
    /// entry; `None` when the file carries no vocabulary.
    pub tokenizer: Option<String>,
    /// Multi-token-prediction layers (`{arch}.nextn_predict_layers`).
    pub nextn_layers: u32,
    /// Tokens a sliding-window layer attends to (`attention.sliding_window`);
    /// 0 when every layer sees the whole context.
    pub sliding_window: u32,
    /// Per layer, whether it uses the sliding window: from
    /// `attention.sliding_window_pattern` (an array, or every n-th layer
    /// full), or the architecture's known pattern. Empty when unknown, and
    /// then every layer is counted at the full context.
    pub swa_pattern: Vec<bool>,
    /// Per-layer KV heads when the header lists them; empty for one count.
    pub kv_heads: Vec<u32>,
    /// Sliding-window layers' key and value widths when they differ (0: same).
    pub key_length_swa: u32,
    pub value_length_swa: u32,
    /// Total bytes of MoE routed-expert tensors (`ffn_*_exps`) in the tensor table;
    /// 0 when absent.
    pub expert_bytes: u64,
    /// First layer with routed experts: some mixtures of experts start with a
    /// few dense layers. 0 for a dense model.
    pub first_expert_block: u32,
    /// Interval between full-attention layers in hybrid linear/full architectures
    /// (e.g. `4` for Qwen3.5/Qwen3.6 where every 4th layer keeps full KV cache);
    /// `0` when all layers use standard attention or `swa_pattern`.
    pub full_attention_interval: u32,
    /// Active routed experts per token (`{arch}.expert_used_count`); 0 for dense.
    pub expert_used_count: u32,
    /// Number of rotary-embedding dimensions per head (`{arch}.rope.dimension_count`).
    pub rope_dimension_count: u32,
    /// RoPE base frequency (`{arch}.rope.freq_base`), rounded to nearest integer.
    pub rope_freq_base: Option<u32>,
    /// RoPE scaling type (`{arch}.rope.scaling.type`), e.g. `"yarn"` or `"linear"`.
    pub rope_scaling_type: Option<String>,
    /// RoPE scaling factor (`{arch}.rope.scaling.factor`), scaled by 1000 to preserve `Eq`.
    pub rope_scaling_factor_milli: Option<u32>,
}

impl GgufMeta {
    pub fn is_moe(&self) -> bool {
        self.expert_count > 1
    }

    pub fn expert_mb(&self) -> u64 {
        self.expert_bytes / (1_024 * 1_024)
    }

    fn head_dim(&self) -> u32 {
        self.embedding_length
            .checked_div(self.head_count)
            .unwrap_or(0)
    }

    /// K + V width per layer per token.
    pub fn kv_width(&self) -> u64 {
        let kv_heads = u64::from(if self.head_count_kv > 0 {
            self.head_count_kv
        } else {
            self.head_count
        });
        let k = u64::from(if self.key_length > 0 {
            self.key_length
        } else {
            self.head_dim()
        });
        let v = u64::from(if self.value_length > 0 {
            self.value_length
        } else {
            self.head_dim()
        });
        kv_heads * (k + v)
    }

    /// Separate `(k_values, v_values)` cached elements for `ctx` tokens so
    /// planned `-ctk`/`-ctv` quants and asymmetric key/value widths size
    /// independently. A full layer holds `ctx` tokens and a sliding-window
    /// layer holds `swa_cells` (at most `ctx`); hybrid linear/full
    /// architectures only hold growing KV cache on full-attention layers.
    pub fn kv_values_split(&self, ctx: u64, swa_cells: u64) -> (u64, u64) {
        let max_heads = u64::from(if self.head_count_kv > 0 {
            self.head_count_kv
        } else {
            self.head_count
        });
        let k_dim = u64::from(if self.key_length > 0 {
            self.key_length
        } else {
            self.head_dim()
        });
        let v_dim = u64::from(if self.value_length > 0 {
            self.value_length
        } else {
            self.head_dim()
        });
        let (k_swa_dim, v_swa_dim) = match (self.key_length_swa, self.value_length_swa) {
            (0, 0) => (k_dim, v_dim),
            (k, v) => (
                u64::from(if k > 0 { k } else { v }),
                u64::from(if v > 0 { v } else { k }),
            ),
        };
        let interval = usize::try_from(self.full_attention_interval).unwrap_or(usize::MAX);
        let per_layer_zero = self.kv_heads.contains(&0);
        let mut k_total = 0u64;
        let mut v_total = 0u64;
        for il in 0..self.block_count as usize {
            let heads = if let Some(&h) = self.kv_heads.get(il) {
                if interval > 0 && !per_layer_zero && (il + 1) % interval != 0 {
                    0
                } else {
                    u64::from(h)
                }
            } else if interval > 0 && (il + 1) % interval != 0 {
                0
            } else {
                max_heads
            };
            let swa = self.sliding_window > 0 && self.swa_pattern.get(il) == Some(&true);
            let cells = if swa { ctx.min(swa_cells) } else { ctx };
            let (kd, vd) = if swa {
                (k_swa_dim, v_swa_dim)
            } else {
                (k_dim, v_dim)
            };
            k_total = k_total.saturating_add(heads.saturating_mul(kd).saturating_mul(cells));
            v_total = v_total.saturating_add(heads.saturating_mul(vd).saturating_mul(cells));
        }
        (k_total, v_total)
    }

    /// Cached K + V values for `ctx` tokens: each layer's KV heads times its
    /// key and value widths, a full layer at `ctx` and a sliding-window layer
    /// at `swa_cells` (at most `ctx`). Hybrid linear/full architectures only
    /// hold growing KV cache on full-attention layers.
    pub fn kv_values(&self, ctx: u64, swa_cells: u64) -> u64 {
        let (k, v) = self.kv_values_split(ctx, swa_cells);
        k.saturating_add(v)
    }
}

/// Default `full_attention_interval` for hybrid architectures when omitted.
fn known_full_attention_interval(arch: &str) -> u32 {
    match arch {
        "qwen35" | "qwen35moe" | "qwen3next" | "qwen4moe" => 4,
        _ => 0,
    }
}

/// `swa_pattern` for "every `n`-th layer is full" over `layers` layers (as
/// llama.cpp reads a scalar pattern: layer `il` slides when `il % n < n - 1`).
pub fn every_nth_full(n: u32, layers: u32) -> Vec<bool> {
    (0..layers).map(|il| n > 0 && il % n < n - 1).collect()
}

/// The sliding-window pattern an architecture uses when its header gives none.
fn known_pattern(arch: &str) -> Option<u32> {
    match arch {
        "gemma3" => Some(6),
        _ => None,
    }
}

const MAX_STRING: u64 = 1 << 20;
const MAX_KV: u64 = 1 << 16;
const MAX_TENSORS: u64 = 1 << 16;
const MAX_ARRAY: u64 = 1 << 20;
const MAX_DIMS: u32 = 8;

/// What a GGUF file is expected to be. A language model (chat, draft, vision
/// projector) names its `general.architecture`; diffusion, voice and other
/// weight files written by stable-diffusion.cpp style converters often carry
/// no keys at all, only tensors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GgufExpect {
    Llm,
    Weights,
}

/// Header + tensor layout needed by the GGUF safety scanner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GgufScanInfo {
    pub meta: GgufMeta,
    pub chat_templates: Vec<String>,
    pub data_end: u64,
    pub alignment: u64,
    pub tensor_count: u64,
}

/// Metadata-only header info parsed before tensor table or weight bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderScanInfo {
    pub arch: String,
    pub chat_templates: Vec<String>,
    pub is_split_continuation: bool,
    pub tensor_count: u64,
    /// The file carries its own picture reader (Ollama packs some models so).
    pub vision: bool,
}

struct CountRead<'a, R: ?Sized> {
    inner: &'a mut R,
    read: u64,
}

impl<R: Read + ?Sized> Read for CountRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read = self.read.saturating_add(n as u64);
        Ok(n)
    }
}

/// `(blck_size, type_size)` for GGUF `ggml_type` 0..=43 (with removed slots rejected).
pub fn ggml_type_layout(t: u32) -> Result<(u64, u64), String> {
    match t {
        0 => Ok((1, 4)),   // F32
        1 => Ok((1, 2)),   // F16
        2 => Ok((32, 18)), // Q4_0
        3 => Ok((32, 20)), // Q4_1
        4 | 5 => Err(format!("removed ggml_type {t}")),
        6 => Ok((32, 22)),    // Q5_0
        7 => Ok((32, 24)),    // Q5_1
        8 => Ok((32, 34)),    // Q8_0
        9 => Ok((32, 36)),    // Q8_1
        10 => Ok((256, 84)),  // Q2_K
        11 => Ok((256, 110)), // Q3_K
        12 => Ok((256, 144)), // Q4_K
        13 => Ok((256, 176)), // Q5_K
        14 => Ok((256, 210)), // Q6_K
        15 => Ok((256, 292)), // Q8_K
        16 => Ok((256, 66)),  // IQ2_XXS
        17 => Ok((256, 74)),  // IQ2_XS
        18 => Ok((256, 98)),  // IQ3_XXS
        19 => Ok((256, 50)),  // IQ1_S
        20 => Ok((32, 18)),   // IQ4_NL
        21 => Ok((256, 110)), // IQ3_S
        22 => Ok((256, 82)),  // IQ2_S
        23 => Ok((256, 136)), // IQ4_XS
        24 => Ok((1, 1)),     // I8
        25 => Ok((1, 2)),     // I16
        26 => Ok((1, 4)),     // I32
        27 => Ok((1, 8)),     // I64
        28 => Ok((1, 8)),     // F64
        29 => Ok((256, 56)),  // IQ1_M
        30 => Ok((1, 2)),     // BF16
        31..=33 => Err(format!("removed ggml_type {t}")),
        34 => Ok((256, 54)), // TQ1_0
        35 => Ok((256, 66)), // TQ2_0
        36..=38 => Err(format!("removed ggml_type {t}")),
        39 => Ok((32, 17)),  // MXFP4
        40 => Ok((64, 36)),  // NVFP4
        41 => Ok((128, 18)), // Q1_0
        42 => Ok((64, 18)),  // Q2_0
        43 => Ok((1, 1)),    // F8_E4M3
        _ => Err(format!("unknown ggml_type {t}")),
    }
}

fn align_up(offset: u64, alignment: u64) -> Result<u64, String> {
    if alignment == 0 || !alignment.is_power_of_two() || alignment > (1 << 20) {
        return Err(format!("invalid GGUF alignment {alignment}"));
    }
    let mask = alignment - 1;
    offset
        .checked_add(mask)
        .map(|v| v & !mask)
        .ok_or_else(|| "GGUF data offset overflows".to_string())
}

fn u32_le(r: &mut impl Read) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(u32::from_le_bytes(b))
}

fn u64_le(r: &mut impl Read) -> Result<u64, String> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(u64::from_le_bytes(b))
}

fn skip(r: &mut impl Read, n: u64) -> Result<(), String> {
    let got = std::io::copy(&mut r.take(n), &mut std::io::sink()).map_err(|e| e.to_string())?;
    (got == n)
        .then_some(())
        .ok_or_else(|| "GGUF header ends early".to_string())
}

fn string(r: &mut impl Read) -> Result<String, String> {
    let n = u64_le(r)?;
    if n > MAX_STRING {
        return Err(format!("GGUF string of {n} bytes"));
    }
    let mut b = vec![0u8; n as usize];
    r.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}

/// A value: its integer when it is one (the largest item of an integer
/// array), its text when it is a string, every item of an integer array
/// that was asked for.
enum Value {
    Int(u64),
    Float(f64),
    Ints(Vec<u64>),
    Text(String),
    Texts(Vec<String>),
    Other,
}

fn scalar_size(t: u32) -> Option<u64> {
    match t {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

fn int_of(t: u32, r: &mut impl Read) -> Result<Option<u64>, String> {
    let size = scalar_size(t).ok_or_else(|| format!("GGUF type {t}"))?;
    let mut b = [0u8; 8];
    r.read_exact(&mut b[..size as usize])
        .map_err(|e| e.to_string())?;
    let v = u64::from_le_bytes(b);
    Ok(matches!(t, 0..=5 | 10 | 11).then_some(v))
}

fn scalar_value(t: u32, r: &mut impl Read) -> Result<Value, String> {
    let size = scalar_size(t).ok_or_else(|| format!("GGUF type {t}"))?;
    let mut b = [0u8; 8];
    r.read_exact(&mut b[..size as usize])
        .map_err(|e| e.to_string())?;
    match t {
        0..=5 | 10 | 11 => Ok(Value::Int(u64::from_le_bytes(b))),
        6 => Ok(Value::Float(f64::from(f32::from_le_bytes([
            b[0], b[1], b[2], b[3],
        ])))),
        12 => Ok(Value::Float(f64::from_le_bytes(b))),
        _ => Ok(Value::Other),
    }
}

/// An array item as a number, a bool as 0 or 1 (a sliding-window pattern
/// is a bool per layer).
fn item_of(t: u32, r: &mut impl Read) -> Result<u64, String> {
    if t == 7 {
        let mut b = [0u8; 1];
        r.read_exact(&mut b).map_err(|e| e.to_string())?;
        return Ok(u64::from(b[0] != 0));
    }
    Ok(int_of(t, r)?.unwrap_or(0))
}

/// A `[PAD<n>]` filler the GGUF converter adds to round a vocabulary up to
/// the embedding size. Sizes of one family differ only in these, so the
/// tokenizer hash leaves them out (llama.cpp drafts across such a gap).
fn is_pad_token(s: &str) -> bool {
    s.strip_prefix("[PAD")
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// `tokens` hashes each item of a string array instead of skipping it;
/// `keep` returns every item of a number array; `keep_texts` returns every
/// item of a string array.
fn value(
    t: u32,
    r: &mut impl Read,
    tokens: Option<&mut Sha256>,
    keep: bool,
    keep_texts: bool,
) -> Result<Value, String> {
    match t {
        8 => Ok(Value::Text(string(r)?)),
        9 => {
            let item = u32_le(r)?;
            let len = u64_le(r)?;
            if len > MAX_ARRAY {
                return Err(format!("GGUF array lists {len} items"));
            }
            if item == 8 {
                match tokens {
                    Some(h) => {
                        for _ in 0..len {
                            let s = string(r)?;
                            if is_pad_token(&s) {
                                continue;
                            }
                            h.update((s.len() as u64).to_le_bytes());
                            h.update(s.as_bytes());
                        }
                    }
                    None if keep_texts && len <= MAX_KV => {
                        let mut all = Vec::with_capacity(len as usize);
                        for _ in 0..len {
                            all.push(string(r)?);
                        }
                        return Ok(Value::Texts(all));
                    }
                    None => {
                        for _ in 0..len {
                            let n = u64_le(r)?;
                            if n > MAX_STRING {
                                return Err(format!("GGUF string of {n} bytes"));
                            }
                            skip(r, n)?;
                        }
                    }
                }
                return Ok(Value::Other);
            }
            if item == 9 {
                return Err("GGUF nested array".into());
            }
            if keep && len <= MAX_KV {
                let mut all = Vec::with_capacity(len as usize);
                for _ in 0..len {
                    all.push(item_of(item, r)?);
                }
                return Ok(Value::Ints(all));
            }
            let mut best = None;
            for _ in 0..len {
                if let Some(v) = int_of(item, r)? {
                    best = best.max(Some(v));
                }
            }
            Ok(best.map_or(Value::Other, Value::Int))
        }
        _ => scalar_value(t, r),
    }
}

/// The layer of a `blk.<n>.` tensor.
fn tensor_block(name: &str) -> Option<u32> {
    name.strip_prefix("blk.")?.split('.').next()?.parse().ok()
}

/// True for MoE routed-expert tensors (`ffn_*_exps`), excluding shared experts
/// (`ffn_*_shexp`).
fn is_expert_tensor(name: &str) -> bool {
    name.split('.')
        .any(|seg| seg.starts_with("ffn_") && seg.ends_with("_exps"))
}

struct ParsedKv {
    tensors: u64,
    ints: Vec<(String, u64)>,
    floats: Vec<(String, f64)>,
    rope_scaling_types: Vec<(String, String)>,
    pattern: Option<Vec<u64>>,
    heads: Vec<u64>,
    arch: String,
    vocab_model: String,
    vocab: Option<Sha256>,
    chat_templates: Vec<String>,
    is_split_continuation: bool,
    vision: bool,
}

fn parse_kv_section(
    r: &mut CountRead<'_, impl Read>,
    allow_split_continuation: bool,
    expect: GgufExpect,
) -> Result<ParsedKv, String> {
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic).map_err(|e| e.to_string())?;
    if &magic != b"GGUF" {
        return Err("not a GGUF file".into());
    }
    let version = u32_le(r)?;
    if !(2..=3).contains(&version) {
        return Err(format!("GGUF version {version} is not supported"));
    }
    let tensors = u64_le(r)?;
    if tensors > MAX_TENSORS {
        return Err(format!("GGUF header lists {tensors} tensors"));
    }
    let kv = u64_le(r)?;
    if kv > MAX_KV {
        return Err(format!("GGUF header lists {kv} keys"));
    }
    let mut ints = Vec::new();
    let mut floats = Vec::new();
    let mut rope_scaling_types = Vec::new();
    let mut pattern: Option<Vec<u64>> = None;
    let mut heads: Vec<u64> = Vec::new();
    let mut arch = String::new();
    let mut vocab_model = String::new();
    let mut vocab: Option<Sha256> = None;
    let mut chat_templates = Vec::new();
    for _ in 0..kv {
        let key = string(r)?;
        let t = u32_le(r)?;
        let sink = (key == "tokenizer.ggml.tokens").then(|| vocab.insert(Sha256::new()));
        let is_pattern = key.ends_with(".attention.sliding_window_pattern");
        let is_heads = key.ends_with(".attention.head_count_kv");
        let is_rope_scaling_type = key.ends_with(".rope.scaling.type");
        let is_chat_template =
            key == "tokenizer.chat_template" || key.starts_with("tokenizer.chat_template.");
        match value(t, r, sink, is_pattern || is_heads, is_chat_template)? {
            Value::Text(s) if key == "general.architecture" => arch = s,
            Value::Text(s) if key == "tokenizer.ggml.model" => vocab_model = s,
            Value::Text(s) if is_rope_scaling_type => rope_scaling_types.push((key, s)),
            Value::Text(s) if is_chat_template => chat_templates.push(s),
            Value::Texts(all) if is_chat_template => chat_templates.extend(all),
            Value::Int(v) => ints.push((key, v)),
            Value::Float(v) => floats.push((key, v)),
            Value::Ints(all) => {
                ints.push((key, all.iter().copied().max().unwrap_or(0)));
                if is_pattern {
                    pattern = Some(all);
                } else {
                    heads = all;
                }
            }
            _ => {}
        }
    }
    let vision = ints
        .iter()
        .any(|(k, v)| k.ends_with(".vision.block_count") && *v > 0);
    let is_split_continuation = ints.iter().any(|(k, v)| k == "split.no" && *v > 0);
    match expect {
        GgufExpect::Llm
            if arch.is_empty() && !(allow_split_continuation && is_split_continuation) =>
        {
            return Err("GGUF header has no general.architecture".into());
        }
        GgufExpect::Weights if tensors == 0 => {
            return Err("GGUF header lists no tensors".into());
        }
        _ => {}
    }
    Ok(ParsedKv {
        tensors,
        ints,
        floats,
        rope_scaling_types,
        pattern,
        heads,
        arch,
        vocab_model,
        vocab,
        chat_templates,
        is_split_continuation,
        vision,
    })
}

fn parse_inner(
    r: &mut impl Read,
    file_bytes: u64,
    allow_split_continuation: bool,
    expect: GgufExpect,
) -> Result<GgufScanInfo, String> {
    let mut r = CountRead { inner: r, read: 0 };
    let parsed = parse_kv_section(&mut r, allow_split_continuation, expect)?;
    let tensors = parsed.tensors;
    let ints = parsed.ints;
    let floats = parsed.floats;
    let rope_scaling_types = parsed.rope_scaling_types;
    let pattern = parsed.pattern;
    let heads = parsed.heads;
    let arch = parsed.arch;
    let vocab_model = parsed.vocab_model;
    let tokenizer = parsed.vocab.map(|h| {
        let tokens = hex::encode(h.finalize());
        hex::encode(Sha256::digest(format!("{vocab_model}\0{tokens}")))
    });
    let get = |suffix: &str| -> u32 {
        let key = format!("{arch}.{suffix}");
        ints.iter()
            .find(|(k, _)| *k == key)
            .map_or(0, |(_, v)| u32::try_from(*v).unwrap_or(u32::MAX))
    };
    let get_float_or_int = |suffix: &str| -> Option<f64> {
        let key = format!("{arch}.{suffix}");
        floats
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v)
            .or_else(|| ints.iter().find(|(k, _)| *k == key).map(|(_, v)| *v as f64))
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    let rope_freq_base = get_float_or_int("rope.freq_base").map(|v| {
        let rounded = v.round();
        if rounded >= f64::from(u32::MAX) {
            u32::MAX
        } else {
            rounded as u32
        }
    });
    let rope_scaling_type = {
        let key = format!("{arch}.rope.scaling.type");
        rope_scaling_types
            .into_iter()
            .find(|(k, _)| *k == key)
            .map(|(_, s)| s)
            .filter(|s| !s.is_empty())
    };
    let rope_scaling_factor_milli = get_float_or_int("rope.scaling.factor").map(|v| {
        let scaled = (v * 1_000.0).round();
        if scaled >= f64::from(u32::MAX) {
            u32::MAX
        } else {
            scaled as u32
        }
    });
    let chat_templates = parsed.chat_templates;
    let alignment = ints
        .iter()
        .find(|(k, _)| k == "general.alignment")
        .map_or(32, |(_, v)| *v);
    if alignment == 0 || !alignment.is_power_of_two() || alignment > (1 << 20) {
        return Err(format!("invalid GGUF alignment {alignment}"));
    }

    let mut data_end = r.read;
    let mut expert_bytes: u64 = 0;
    let mut first_expert_block: Option<u32> = None;
    if tensors > 0 {
        let mut max_tensor_end: u64 = 0;
        for _ in 0..tensors {
            let name = string(&mut r)?;
            let n_dims = u32_le(&mut r)?;
            if n_dims == 0 || n_dims > MAX_DIMS {
                return Err(format!("invalid GGUF tensor dims {n_dims}"));
            }
            let mut n_elems: u64 = 1;
            for _ in 0..n_dims {
                let d = u64_le(&mut r)?;
                n_elems = n_elems
                    .checked_mul(d)
                    .ok_or_else(|| "GGUF tensor element count overflows".to_string())?;
            }
            let ggml_t = u32_le(&mut r)?;
            let (blck_size, type_size) = ggml_type_layout(ggml_t)?;
            let offset = u64_le(&mut r)?;
            if !n_elems.is_multiple_of(blck_size) {
                return Err(format!(
                    "GGUF tensor element count {n_elems} is not a multiple of block size {blck_size}"
                ));
            }
            let blocks = n_elems / blck_size;
            let tensor_bytes = blocks
                .checked_mul(type_size)
                .ok_or_else(|| "GGUF tensor byte size overflows".to_string())?;
            if is_expert_tensor(&name) {
                expert_bytes = expert_bytes.saturating_add(tensor_bytes);
                first_expert_block = match (first_expert_block, tensor_block(&name)) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
            }
            let end = offset
                .checked_add(tensor_bytes)
                .ok_or_else(|| "GGUF tensor offset overflows".to_string())?;
            max_tensor_end = max_tensor_end.max(end);
        }
        let data_offset = align_up(r.read, alignment)?;
        data_end = data_offset
            .checked_add(max_tensor_end)
            .ok_or_else(|| "GGUF data end overflows".to_string())?;
    }

    let block_count = get("block_count");
    let sliding_window = get("attention.sliding_window");
    let swa_pattern = match pattern {
        Some(all) => all.iter().map(|v| *v != 0).collect(),
        None => match get("attention.sliding_window_pattern") {
            0 => known_pattern(&arch).map_or_else(Vec::new, |n| every_nth_full(n, block_count)),
            n => every_nth_full(n, block_count),
        },
    };
    let swa_pattern = if sliding_window > 0 {
        swa_pattern
    } else {
        Vec::new()
    };
    let full_attention_interval = match get("full_attention_interval") {
        0 => known_full_attention_interval(&arch),
        n => n,
    };
    let expert_used_count = get("expert_used_count");
    // Seen in the tensor table, else what the header says: the first file of
    // a split model may hold no experts at all.
    let first_expert_block = first_expert_block.unwrap_or_else(|| get("leading_dense_block_count"));
    let rope_dimension_count = get("rope.dimension_count");
    let meta = GgufMeta {
        block_count,
        context_length: get("context_length"),
        embedding_length: get("embedding_length"),
        head_count: get("attention.head_count"),
        head_count_kv: get("attention.head_count_kv"),
        key_length: get("attention.key_length"),
        value_length: get("attention.value_length"),
        expert_count: get("expert_count"),
        file_mb: file_bytes / (1_024 * 1_024),
        tokenizer,
        nextn_layers: get("nextn_predict_layers"),
        sliding_window,
        swa_pattern,
        kv_heads: heads
            .into_iter()
            .map(|h| u32::try_from(h).unwrap_or(u32::MAX))
            .collect(),
        key_length_swa: get("attention.key_length_swa"),
        value_length_swa: get("attention.value_length_swa"),
        arch,
        expert_bytes,
        first_expert_block,
        full_attention_interval,
        expert_used_count,
        rope_dimension_count,
        rope_freq_base,
        rope_scaling_type,
        rope_scaling_factor_milli,
    };
    Ok(GgufScanInfo {
        meta,
        chat_templates,
        data_end,
        alignment,
        tensor_count: tensors,
    })
}

/// The header of a GGUF v2/v3 stream.
pub fn parse_meta(r: &mut impl Read, file_bytes: u64) -> Result<GgufMeta, String> {
    parse_inner(r, file_bytes, false, GgufExpect::Llm).map(|info| info.meta)
}

/// Header + chat templates + tensor table layout of a GGUF v2/v3 stream.
pub fn parse_scan_info(r: &mut impl Read, file_bytes: u64) -> Result<GgufScanInfo, String> {
    parse_inner(r, file_bytes, true, GgufExpect::Llm)
}

/// [`parse_scan_info`] for a file of the given kind: [`GgufExpect::Weights`]
/// needs no `general.architecture` but at least one tensor.
pub fn parse_scan_info_for(
    r: &mut impl Read,
    file_bytes: u64,
    expect: GgufExpect,
) -> Result<GgufScanInfo, String> {
    parse_inner(r, file_bytes, true, expect)
}

/// Read only the GGUF metadata header (magic, counts, KV pairs) without
/// reading the tensor table or weight bytes.
pub fn parse_header_scan(
    r: &mut impl Read,
    allow_split_continuation: bool,
    expect: GgufExpect,
) -> Result<HeaderScanInfo, String> {
    let mut r = CountRead { inner: r, read: 0 };
    let parsed = parse_kv_section(&mut r, allow_split_continuation, expect)?;
    Ok(HeaderScanInfo {
        arch: parsed.arch,
        chat_templates: parsed.chat_templates,
        is_split_continuation: parsed.is_split_continuation,
        tensor_count: parsed.tensors,
        vision: parsed.vision,
    })
}

/// Ordered sibling shard paths for a split GGUF filename (`<stem>-DDDDD-of-DDDDD.gguf`),
/// or `None` when `path` does not follow llama.cpp's split-shard naming.
pub fn split_shard_paths(path: &Path) -> Option<Vec<std::path::PathBuf>> {
    let name = path.file_name()?.to_str()?;
    let (stem, ext) = name.rsplit_once('.')?;
    if !ext.eq_ignore_ascii_case("gguf") || stem.len() < 15 {
        return None;
    }
    let suffix_start = stem.len() - 15;
    if !stem.is_char_boundary(suffix_start) {
        return None;
    }
    let (prefix, tail) = stem.split_at(suffix_start);
    if prefix.is_empty() || !tail.starts_with('-') || &tail[6..10] != "-of-" {
        return None;
    }
    let idx_str = &tail[1..6];
    let cnt_str = &tail[10..15];
    if !idx_str.bytes().all(|b| b.is_ascii_digit()) || !cnt_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let idx: u32 = idx_str.parse().ok()?;
    let count: u32 = cnt_str.parse().ok()?;
    if count < 2 || idx == 0 || idx > count || count > 99_999 {
        return None;
    }
    let parent = path.parent();
    Some(
        (1..=count)
            .map(|i| {
                let shard = format!("{prefix}-{i:05}-of-{count:05}.{ext}");
                match parent {
                    Some(p) if !p.as_os_str().is_empty() => p.join(shard),
                    _ => std::path::PathBuf::from(shard),
                }
            })
            .collect(),
    )
}

/// Existing shard files on disk for `path` (all present split shards in order,
/// or `vec![path]` for a single-file GGUF).
pub fn existing_shards(path: &Path) -> Vec<std::path::PathBuf> {
    if let Some(shards) = split_shard_paths(path) {
        let found: Vec<_> = shards.into_iter().filter(|p| p.is_file()).collect();
        if !found.is_empty() {
            return found;
        }
    }
    if path.is_file() {
        vec![path.to_path_buf()]
    } else {
        Vec::new()
    }
}

/// Total bytes on disk across `path` and any present sibling GGUF shards.
pub fn model_bytes(path: &Path) -> u64 {
    let shards = existing_shards(path);
    if shards.is_empty() {
        std::fs::metadata(path).map_or(0, |m| m.len())
    } else {
        shards
            .iter()
            .map(|p| std::fs::metadata(p).map_or(0, |m| m.len()))
            .sum()
    }
}

pub fn read_meta(path: &Path) -> Result<GgufMeta, String> {
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let shard1_bytes = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut meta = parse_meta(&mut BufReader::new(f), shard1_bytes)?;
    if let Some(shards) = split_shard_paths(path) {
        let mut total_bytes = 0u64;
        let mut first_expert = (meta.expert_bytes > 0).then_some(meta.first_expert_block);
        for shard in &shards {
            if shard == path {
                total_bytes = total_bytes.saturating_add(shard1_bytes);
                continue;
            }
            let Ok(sf) = File::open(shard) else {
                continue;
            };
            let s_bytes = sf.metadata().map(|m| m.len()).unwrap_or(0);
            total_bytes = total_bytes.saturating_add(s_bytes);
            if meta.is_moe()
                && let Ok(info) = parse_scan_info(&mut BufReader::new(sf), s_bytes)
            {
                if info.meta.expert_bytes > 0 {
                    let block = info.meta.first_expert_block;
                    first_expert = Some(first_expert.map_or(block, |b| b.min(block)));
                }
                meta.expert_bytes = meta.expert_bytes.saturating_add(info.meta.expert_bytes);
            }
        }
        meta.first_expert_block = first_expert.unwrap_or(meta.first_expert_block);
        meta.file_mb = total_bytes / (1_024 * 1_024);
    }
    Ok(meta)
}

pub fn read_scan_info(path: &Path) -> Result<GgufScanInfo, String> {
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bytes = f.metadata().map(|m| m.len()).unwrap_or(0);
    parse_scan_info(&mut BufReader::new(f), bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a GGUF v3 header with these keys.
    struct Header(Vec<u8>, u64);

    impl Header {
        fn new() -> Self {
            Header(Vec::new(), 0)
        }

        fn key(mut self, k: &str, t: u32) -> Self {
            self.0.extend((k.len() as u64).to_le_bytes());
            self.0.extend(k.as_bytes());
            self.0.extend(t.to_le_bytes());
            self.1 += 1;
            self
        }

        fn text(self, k: &str, v: &str) -> Self {
            let mut s = self.key(k, 8);
            s.0.extend((v.len() as u64).to_le_bytes());
            s.0.extend(v.as_bytes());
            s
        }

        fn u32(self, k: &str, v: u32) -> Self {
            let mut s = self.key(k, 4);
            s.0.extend(v.to_le_bytes());
            s
        }

        fn f32(self, k: &str, v: f32) -> Self {
            let mut s = self.key(k, 6);
            s.0.extend(v.to_le_bytes());
            s
        }

        fn i32_array(self, k: &str, v: &[i32]) -> Self {
            let mut s = self.key(k, 9);
            s.0.extend(5u32.to_le_bytes());
            s.0.extend((v.len() as u64).to_le_bytes());
            for x in v {
                s.0.extend(x.to_le_bytes());
            }
            s
        }

        fn bool_array(self, k: &str, v: &[bool]) -> Self {
            let mut s = self.key(k, 9);
            s.0.extend(7u32.to_le_bytes());
            s.0.extend((v.len() as u64).to_le_bytes());
            s.0.extend(v.iter().map(|b| u8::from(*b)));
            s
        }

        fn text_array(self, k: &str, v: &[&str]) -> Self {
            let mut s = self.key(k, 9);
            s.0.extend(8u32.to_le_bytes());
            s.0.extend((v.len() as u64).to_le_bytes());
            for x in v {
                s.0.extend((x.len() as u64).to_le_bytes());
                s.0.extend(x.as_bytes());
            }
            s
        }

        fn bytes(&self) -> Vec<u8> {
            let mut out = b"GGUF".to_vec();
            out.extend(3u32.to_le_bytes());
            out.extend(0u64.to_le_bytes());
            out.extend(self.1.to_le_bytes());
            out.extend(&self.0);
            out
        }
    }

    #[test]
    fn a_header_gives_the_shape_the_auto_config_needs() {
        let h = Header::new()
            .text("general.architecture", "gemma4")
            .text_array("tokenizer.ggml.tokens", &["<pad>", "<eos>", "hello"])
            .u32("gemma4.block_count", 48)
            .u32("gemma4.context_length", 131_072)
            .u32("gemma4.embedding_length", 3_840)
            .u32("gemma4.attention.head_count", 16)
            .i32_array("gemma4.attention.head_count_kv", &[8, 8, 16, 8])
            .u32("gemma4.attention.key_length", 256)
            .u32("gemma4.attention.value_length", 256)
            .f32("gemma4.rope.freq_base", 1_000_000.0)
            .u32("general.alignment", 32);
        let meta = parse_meta(&mut h.bytes().as_slice(), 7_381_382_944).unwrap();
        assert_eq!(
            meta,
            GgufMeta {
                arch: "gemma4".into(),
                block_count: 48,
                context_length: 131_072,
                embedding_length: 3_840,
                head_count: 16,
                head_count_kv: 16,
                key_length: 256,
                value_length: 256,
                expert_count: 0,
                file_mb: 7_039,
                tokenizer: meta.tokenizer.clone(),
                nextn_layers: 0,
                sliding_window: 0,
                swa_pattern: vec![],
                kv_heads: vec![8, 8, 16, 8],
                key_length_swa: 0,
                value_length_swa: 0,
                expert_bytes: 0,
                first_expert_block: 0,
                full_attention_interval: 0,
                expert_used_count: 0,
                rope_dimension_count: 0,
                rope_freq_base: Some(1_000_000),
                rope_scaling_type: None,
                rope_scaling_factor_milli: None,
            }
        );
        assert_eq!(
            meta.tokenizer.as_deref().map(str::len),
            Some(64),
            "a vocabulary gives a SHA-256"
        );
        assert!(!meta.is_moe());
        assert_eq!(meta.kv_width(), 16 * 512);
    }

    #[test]
    fn moe_rope_swa_and_asymmetric_kv_values_split_parse_accurately() {
        let h = Header::new()
            .text("general.architecture", "qwen4moe")
            .u32("qwen4moe.block_count", 8)
            .u32("qwen4moe.context_length", 131_072)
            .u32("qwen4moe.embedding_length", 2_048)
            .u32("qwen4moe.attention.head_count", 16)
            .u32("qwen4moe.attention.head_count_kv", 2)
            .u32("qwen4moe.attention.key_length", 256)
            .u32("qwen4moe.attention.value_length", 128)
            .u32("qwen4moe.attention.sliding_window", 1_024)
            .bool_array(
                "qwen4moe.attention.sliding_window_pattern",
                &[true, true, true, false, true, true, true, false],
            )
            .u32("qwen4moe.expert_count", 128)
            .u32("qwen4moe.expert_used_count", 8)
            .u32("qwen4moe.rope.dimension_count", 64)
            .f32("qwen4moe.rope.freq_base", 150_000.0)
            .text("qwen4moe.rope.scaling.type", "yarn")
            .f32("qwen4moe.rope.scaling.factor", 32.0);
        let meta = parse_meta(&mut h.bytes().as_slice(), 14 * 1_024 * 1_024 * 1_024).unwrap();
        assert_eq!(meta.full_attention_interval, 4);
        assert_eq!(meta.expert_count, 128);
        assert_eq!(meta.expert_used_count, 8);
        assert_eq!(meta.rope_dimension_count, 64);
        assert_eq!(meta.rope_freq_base, Some(150_000));
        assert_eq!(meta.rope_scaling_type.as_deref(), Some("yarn"));
        assert_eq!(meta.rope_scaling_factor_milli, Some(32_000));
        assert!(meta.is_moe());

        // Hybrid interval 4 => only layers 3 and 7 (full layers) hold KV cache.
        let (k_vals, v_vals) = meta.kv_values_split(16_384, 1_536);
        assert_eq!(k_vals, 2 * 2 * 256 * 16_384);
        assert_eq!(v_vals, 2 * 2 * 128 * 16_384);
        assert_eq!(k_vals + v_vals, meta.kv_values(16_384, 1_536));
    }

    #[test]
    fn a_sliding_window_header_counts_its_window_layers_at_the_window_only() {
        // Gemma-4-style: a bool per layer, narrower sliding-window heads.
        let h = Header::new()
            .text("general.architecture", "gemma4")
            .u32("gemma4.block_count", 6)
            .u32("gemma4.attention.head_count", 16)
            .i32_array("gemma4.attention.head_count_kv", &[8, 8, 8, 8, 8, 2])
            .u32("gemma4.attention.key_length", 512)
            .u32("gemma4.attention.value_length", 512)
            .u32("gemma4.attention.key_length_swa", 256)
            .u32("gemma4.attention.value_length_swa", 256)
            .u32("gemma4.attention.sliding_window", 1_024)
            .bool_array(
                "gemma4.attention.sliding_window_pattern",
                &[true, true, true, true, true, false],
            );
        let meta = parse_meta(&mut h.bytes().as_slice(), 0).unwrap();
        assert_eq!(meta.sliding_window, 1_024);
        assert_eq!(meta.swa_pattern, vec![true, true, true, true, true, false]);
        assert_eq!(meta.kv_heads, vec![8, 8, 8, 8, 8, 2]);
        assert_eq!(meta.head_count_kv, 8);
        // Five window layers at 1,536 cells of 8 x 512, one full layer at
        // 32,768 cells of 2 x 1,024.
        assert_eq!(
            meta.kv_values(32_768, 1_536),
            5 * 8 * 512 * 1_536 + 2 * 1_024 * 32_768
        );
        // A context under the window counts every layer at the context.
        assert_eq!(
            meta.kv_values(1_024, 1_536),
            5 * 8 * 512 * 1_024 + 2 * 1_024 * 1_024
        );

        // Gemma-3 carries no pattern: every sixth layer is full.
        let h = Header::new()
            .text("general.architecture", "gemma3")
            .u32("gemma3.block_count", 12)
            .u32("gemma3.attention.head_count", 8)
            .u32("gemma3.attention.head_count_kv", 4)
            .u32("gemma3.attention.key_length", 256)
            .u32("gemma3.attention.value_length", 256)
            .u32("gemma3.attention.sliding_window", 1_024);
        let meta = parse_meta(&mut h.bytes().as_slice(), 0).unwrap();
        assert_eq!(
            meta.swa_pattern,
            vec![true, true, true, true, true, false, true, true, true, true, true, false]
        );
        assert_eq!(
            meta.kv_values(8_192, 1_536),
            4 * 512 * (10 * 1_536 + 2 * 8_192)
        );

        // A scalar pattern n: layer il slides when il % n < n - 1.
        let h = Header::new()
            .text("general.architecture", "cohere2")
            .u32("cohere2.block_count", 8)
            .u32("cohere2.attention.head_count", 8)
            .u32("cohere2.attention.sliding_window", 4_096)
            .u32("cohere2.attention.sliding_window_pattern", 4);
        let meta = parse_meta(&mut h.bytes().as_slice(), 0).unwrap();
        assert_eq!(
            meta.swa_pattern,
            vec![true, true, true, false, true, true, true, false]
        );

        // No window: every layer counts at the full context.
        let h = Header::new()
            .text("general.architecture", "llama")
            .u32("llama.block_count", 4)
            .u32("llama.attention.head_count", 8)
            .u32("llama.attention.sliding_window_pattern", 4);
        let meta = parse_meta(&mut h.bytes().as_slice(), 0).unwrap();
        assert_eq!(meta.swa_pattern, Vec::<bool>::new());
        assert_eq!(meta.kv_values(1_000, 10), 4 * meta.kv_width() * 1_000);
    }

    #[test]
    fn head_dim_falls_back_to_embedding_over_heads_and_moe_reads_experts() {
        let h = Header::new()
            .text("general.architecture", "qwen3moe")
            .u32("qwen3moe.block_count", 48)
            .u32("qwen3moe.embedding_length", 2_048)
            .u32("qwen3moe.attention.head_count", 32)
            .u32("qwen3moe.attention.head_count_kv", 4)
            .u32("qwen3moe.expert_count", 128);
        let meta = parse_meta(&mut h.bytes().as_slice(), 0).unwrap();
        assert!(meta.is_moe());
        assert_eq!(meta.kv_width(), 4 * (64 + 64));
    }

    #[test]
    fn the_tokenizer_hash_matches_only_the_same_vocabulary() {
        let with = |model: &str, tokens: &[&str]| {
            let h = Header::new()
                .text("general.architecture", "gemma4")
                .text("tokenizer.ggml.model", model)
                .text_array("tokenizer.ggml.tokens", tokens)
                .u32("gemma4.nextn_predict_layers", 1);
            parse_meta(&mut h.bytes().as_slice(), 0).unwrap()
        };
        let big = with("gemma4", &["<pad>", "<eos>", "hello", "world"]);
        let small = with("gemma4", &["<pad>", "<eos>", "hello", "world"]);
        assert_eq!(big.nextn_layers, 1);
        assert!(big.tokenizer.is_some());
        assert_eq!(big.tokenizer, small.tokenizer);
        assert_ne!(
            big.tokenizer,
            with("gemma4", &["<pad>", "<eos>", "hello", "world!"]).tokenizer
        );
        assert_ne!(
            big.tokenizer,
            with("llama", &["<pad>", "<eos>", "hello", "world"]).tokenizer
        );
        // Splitting differently is a different vocabulary.
        assert_ne!(
            big.tokenizer,
            with("gemma4", &["<pad>", "<eos>", "helloworld"]).tokenizer
        );
        // A family's sizes pad their vocabularies to different lengths with
        // [PAD<n>] fillers (Qwen2.5-Coder 7B to 152064, 0.5B to 151936): the
        // same vocabulary. A real token that only looks like one still counts.
        let seven_b = with(
            "gemma4",
            &["<pad>", "<eos>", "hello", "world", "[PAD4]", "[PAD5]"],
        );
        let half_b = with("gemma4", &["<pad>", "<eos>", "hello", "world", "[PAD4]"]);
        assert_eq!(seven_b.tokenizer, big.tokenizer);
        assert_eq!(half_b.tokenizer, big.tokenizer);
        assert_ne!(
            with("gemma4", &["<pad>", "<eos>", "hello", "world", "[PAD]"]).tokenizer,
            big.tokenizer
        );
        assert_ne!(
            with("gemma4", &["<pad>", "<eos>", "hello", "world", "[PAD4x]"]).tokenizer,
            big.tokenizer
        );
        let none = Header::new().text("general.architecture", "llama");
        assert_eq!(
            parse_meta(&mut none.bytes().as_slice(), 0)
                .unwrap()
                .tokenizer,
            None
        );
    }

    #[test]
    fn bad_headers_are_refused() {
        assert_eq!(
            parse_meta(&mut b"GGML\x03\0\0\0".as_slice(), 0),
            Err("not a GGUF file".into())
        );
        let mut v1 = b"GGUF".to_vec();
        v1.extend(1u32.to_le_bytes());
        assert_eq!(
            parse_meta(&mut v1.as_slice(), 0),
            Err("GGUF version 1 is not supported".into())
        );
        let no_arch = Header::new().u32("x.block_count", 1);
        assert_eq!(
            parse_meta(&mut no_arch.bytes().as_slice(), 0),
            Err("GGUF header has no general.architecture".into())
        );
        let mut cut = Header::new().text("general.architecture", "llama").bytes();
        cut.truncate(cut.len() - 3);
        assert!(parse_meta(&mut cut.as_slice(), 0).is_err());
    }

    #[test]
    fn read_meta_opens_a_file_on_disk() {
        let dir = std::env::temp_dir().join(format!("grokhub-gguf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.gguf");
        let h = Header::new()
            .text("general.architecture", "llama")
            .u32("llama.block_count", 16);
        std::fs::write(&path, h.bytes()).unwrap();
        assert_eq!(read_meta(&path).unwrap().block_count, 16);
        assert!(read_meta(&dir.join("missing.gguf")).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A stable-diffusion.cpp style GGUF: no keys at all, one F32 tensor of
    /// 4 values (16 bytes), data at a 32-byte boundary, then `pad` bytes.
    fn weights_only_gguf(tensors: u64, pad: usize) -> Vec<u8> {
        let mut raw = b"GGUF".to_vec();
        raw.extend(3u32.to_le_bytes());
        raw.extend(tensors.to_le_bytes());
        raw.extend(0u64.to_le_bytes()); // no keys
        for i in 0..tensors {
            let tname = format!("model.diffusion_model.w{i}");
            raw.extend((tname.len() as u64).to_le_bytes());
            raw.extend(tname.as_bytes());
            raw.extend(1u32.to_le_bytes()); // n_dims
            raw.extend(4u64.to_le_bytes()); // 4 elems
            raw.extend(0u32.to_le_bytes()); // F32
            raw.extend((i * 32).to_le_bytes()); // offset
        }
        let data = raw.len().div_ceil(32) * 32;
        let last_end = if tensors == 0 {
            0
        } else {
            (tensors - 1) * 32 + 16
        };
        raw.resize(data + last_end as usize + pad, 0);
        raw
    }

    #[test]
    fn a_weights_gguf_needs_tensors_but_no_architecture_and_an_llm_still_needs_one() {
        let raw = weights_only_gguf(1, 0);
        let len = raw.len() as u64;
        let info = parse_scan_info_for(&mut raw.as_slice(), len, GgufExpect::Weights).unwrap();
        assert_eq!(info.tensor_count, 1);
        assert_eq!(info.meta.arch, "");
        assert_eq!(info.data_end, len);
        assert_eq!(
            parse_scan_info_for(&mut raw.as_slice(), len, GgufExpect::Llm),
            Err("GGUF header has no general.architecture".into())
        );
        assert_eq!(
            parse_scan_info(&mut raw.as_slice(), len),
            Err("GGUF header has no general.architecture".into())
        );
        assert_eq!(
            parse_meta(&mut raw.as_slice(), len),
            Err("GGUF header has no general.architecture".into())
        );
        let empty = weights_only_gguf(0, 0);
        assert_eq!(
            parse_scan_info_for(
                &mut empty.as_slice(),
                empty.len() as u64,
                GgufExpect::Weights
            ),
            Err("GGUF header lists no tensors".into())
        );
    }

    #[test]
    fn scan_info_tracks_tensor_table_end_and_rejects_absurd_tensor_count() {
        // AC-5: 10^9 tensors rejected cleanly with Err and no OOM.
        let mut huge = b"GGUF".to_vec();
        huge.extend(3u32.to_le_bytes());
        huge.extend(1_000_000_000u64.to_le_bytes());
        huge.extend(0u64.to_le_bytes());
        assert_eq!(
            parse_meta(&mut huge.as_slice(), 0),
            Err("GGUF header lists 1000000000 tensors".into())
        );
        assert_eq!(
            parse_scan_info(&mut huge.as_slice(), 0),
            Err("GGUF header lists 1000000000 tensors".into())
        );

        // A valid 1-tensor Q4_K GGUF with 32-byte alignment.
        let h = Header::new()
            .text("general.architecture", "llama")
            .text("tokenizer.chat_template", "{{ messages }}");
        let mut raw = b"GGUF".to_vec();
        raw.extend(3u32.to_le_bytes());
        raw.extend(1u64.to_le_bytes()); // 1 tensor
        raw.extend(h.1.to_le_bytes());
        raw.extend(&h.0);
        let tname = "blk.0.attn_q.weight";
        raw.extend((tname.len() as u64).to_le_bytes());
        raw.extend(tname.as_bytes());
        raw.extend(2u32.to_le_bytes()); // n_dims = 2
        raw.extend(256u64.to_le_bytes());
        raw.extend(2u64.to_le_bytes()); // 512 elems -> 2 Q4_K blocks -> 288 bytes
        raw.extend(12u32.to_le_bytes()); // Q4_K
        raw.extend(0u64.to_le_bytes()); // offset 0
        let padded_header = raw.len().div_ceil(32) * 32;
        raw.resize(padded_header + 288, 0);
        let info = parse_scan_info(&mut raw.as_slice(), raw.len() as u64).unwrap();
        assert_eq!(info.data_end, raw.len() as u64);
        assert_eq!(info.chat_templates, vec!["{{ messages }}"]);
        assert_eq!(info.tensor_count, 1);

        // Continuation split shard without general.architecture is accepted by parse_scan_info.
        let split = Header::new().u32("split.no", 1).u32("split.count", 2);
        let split_info =
            parse_scan_info(&mut split.bytes().as_slice(), split.bytes().len() as u64).unwrap();
        assert_eq!(split_info.data_end, split.bytes().len() as u64);

        // Every ggml_type 0..=43 is classified explicitly.
        assert_eq!(ggml_type_layout(0), Ok((1, 4)));
        assert_eq!(ggml_type_layout(12), Ok((256, 144)));
        assert_eq!(ggml_type_layout(39), Ok((32, 17)));
        assert_eq!(ggml_type_layout(40), Ok((64, 36)));
        assert_eq!(ggml_type_layout(43), Ok((1, 1)));
        assert!(ggml_type_layout(4).is_err());
        assert!(ggml_type_layout(31).is_err());
        assert!(ggml_type_layout(44).is_err());
    }

    #[test]
    fn parse_meta_sums_only_moe_routed_expert_tensors() {
        let h = Header::new()
            .text("general.architecture", "qwen3moe")
            .u32("qwen3moe.block_count", 2)
            .u32("qwen3moe.expert_count", 8);
        let mut raw = b"GGUF".to_vec();
        raw.extend(3u32.to_le_bytes());
        raw.extend(4u64.to_le_bytes());
        raw.extend(h.1.to_le_bytes());
        raw.extend(&h.0);

        let push_q4k = |buf: &mut Vec<u8>, name: &str, blocks: u64, offset: u64| {
            buf.extend((name.len() as u64).to_le_bytes());
            buf.extend(name.as_bytes());
            buf.extend(2u32.to_le_bytes());
            buf.extend(256u64.to_le_bytes());
            buf.extend(blocks.to_le_bytes());
            buf.extend(12u32.to_le_bytes()); // Q4_K: 256 elems = 144 bytes
            buf.extend(offset.to_le_bytes());
        };
        push_q4k(&mut raw, "blk.0.attn_q.weight", 4, 0); // dense: 576 bytes (excluded)
        push_q4k(&mut raw, "blk.0.ffn_gate_exps.weight", 10, 576); // expert: 1_440 bytes
        push_q4k(&mut raw, "blk.0.ffn_down_exps.weight", 20, 2_016); // expert: 2_880 bytes
        push_q4k(&mut raw, "blk.0.ffn_gate_shexp.weight", 5, 4_896); // shared expert: 720 bytes (excluded)

        let meta = parse_meta(&mut raw.as_slice(), 100 * 1_024 * 1_024).unwrap();
        assert_eq!(meta.expert_bytes, 4_320);
        assert!(meta.is_moe());
    }

    #[test]
    fn the_first_layer_with_experts_comes_from_the_tensors_then_the_header() {
        let meta = |tensors: &[&str], header: u32| {
            let h = Header::new()
                .text("general.architecture", "glm4moe")
                .u32("glm4moe.block_count", 6)
                .u32("glm4moe.leading_dense_block_count", header)
                .u32("glm4moe.expert_count", 8);
            let mut raw = b"GGUF".to_vec();
            raw.extend(3u32.to_le_bytes());
            raw.extend((tensors.len() as u64).to_le_bytes());
            raw.extend(h.1.to_le_bytes());
            raw.extend(&h.0);
            for name in tensors {
                raw.extend((name.len() as u64).to_le_bytes());
                raw.extend(name.as_bytes());
                raw.extend(1u32.to_le_bytes());
                raw.extend(256u64.to_le_bytes());
                raw.extend(12u32.to_le_bytes());
                raw.extend(0u64.to_le_bytes());
            }
            parse_meta(&mut raw.as_slice(), 1_024).unwrap()
        };
        let table = [
            "blk.0.ffn_down.weight",
            "blk.10.ffn_up_exps.weight",
            "blk.3.ffn_up_exps.weight",
        ];
        assert_eq!(meta(&table, 1).first_expert_block, 3);
        assert_eq!(meta(&[], 2).first_expert_block, 2);
        assert_eq!(meta(&["blk.0.ffn_up_exps.weight"], 0).first_expert_block, 0);
    }

    #[test]
    fn split_gguf_sums_all_shards_and_scans_continuation_experts() {
        let dir = std::env::temp_dir().join(format!("gh-gguf-split-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Shard 1: metadata only (0 tensors), like Qwen4-35B-A3B shard 00001-of-00002.
        let s1 = dir.join("model-00001-of-00002.gguf");
        let h1 = Header::new()
            .text("general.architecture", "qwen3moe")
            .u32("qwen3moe.block_count", 2)
            .u32("qwen3moe.context_length", 32_768)
            .u32("qwen3moe.attention.head_count", 16)
            .u32("qwen3moe.attention.head_count_kv", 4)
            .u32("qwen3moe.embedding_length", 2_048)
            .u32("qwen3moe.expert_count", 64);
        std::fs::write(&s1, h1.bytes()).unwrap();

        // Shard 2: continuation header + routed expert tensor + padding to 4 MiB.
        let s2 = dir.join("model-00002-of-00002.gguf");
        let h2 = Header::new().u32("split.no", 1).u32("split.count", 2);
        let mut raw2 = b"GGUF".to_vec();
        raw2.extend(3u32.to_le_bytes());
        raw2.extend(1u64.to_le_bytes()); // 1 tensor
        raw2.extend(h2.1.to_le_bytes());
        raw2.extend(&h2.0);
        let tname = "blk.0.ffn_gate_exps.weight";
        raw2.extend((tname.len() as u64).to_le_bytes());
        raw2.extend(tname.as_bytes());
        raw2.extend(2u32.to_le_bytes());
        raw2.extend(256u64.to_le_bytes());
        raw2.extend(1_024u64.to_le_bytes()); // 1024 Q4_K blocks = 147_456 bytes
        raw2.extend(12u32.to_le_bytes());
        raw2.extend(0u64.to_le_bytes());
        raw2.resize(4 * 1_024 * 1_024, 0);
        std::fs::write(&s2, &raw2).unwrap();

        let expected_bytes = h1.bytes().len() as u64 + raw2.len() as u64;
        assert_eq!(model_bytes(&s1), expected_bytes);
        assert_eq!(existing_shards(&s1), vec![s1.clone(), s2]);
        let meta = read_meta(&s1).unwrap();
        assert_eq!(meta.file_mb, expected_bytes / (1_024 * 1_024));
        assert_eq!(meta.expert_bytes, 1_024 * 144);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_first_expert_layer_is_the_lowest_of_all_shards() {
        let dir = std::env::temp_dir().join(format!("gh-gguf-moe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |shard: u32, header: Header, block: u32| {
            let mut raw = b"GGUF".to_vec();
            raw.extend(3u32.to_le_bytes());
            raw.extend(1u64.to_le_bytes());
            raw.extend(header.1.to_le_bytes());
            raw.extend(&header.0);
            let name = format!("blk.{block}.ffn_up_exps.weight");
            raw.extend((name.len() as u64).to_le_bytes());
            raw.extend(name.as_bytes());
            raw.extend(1u32.to_le_bytes());
            raw.extend(256u64.to_le_bytes());
            raw.extend(12u32.to_le_bytes());
            raw.extend(0u64.to_le_bytes());
            let path = dir.join(format!("model-0000{shard}-of-00003.gguf"));
            std::fs::write(&path, raw).unwrap();
            path
        };
        let main = Header::new()
            .text("general.architecture", "qwen3moe")
            .u32("qwen3moe.block_count", 12)
            .u32("qwen3moe.expert_count", 64);
        let first = write(1, main, 10);
        write(2, Header::new().u32("split.no", 1), 2);
        write(3, Header::new().u32("split.no", 2), 5);
        assert_eq!(read_meta(&first).unwrap().first_expert_block, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hybrid_attention_header_sizes_kv_for_full_layers_only() {
        // 40 layers, every 4th full attention (10 full layers), 2 KV heads, 256+256 widths.
        let h = Header::new()
            .text("general.architecture", "qwen35moe")
            .u32("qwen35moe.block_count", 40)
            .u32("qwen35moe.attention.head_count", 16)
            .u32("qwen35moe.attention.head_count_kv", 2)
            .u32("qwen35moe.attention.key_length", 256)
            .u32("qwen35moe.attention.value_length", 256)
            .u32("qwen35moe.full_attention_interval", 4);
        let meta = parse_meta(&mut h.bytes().as_slice(), 0).unwrap();
        assert_eq!(meta.full_attention_interval, 4);
        // 10 * 2 * (256 + 256) * 32,768 values; at f16 (2 B/value) = 640 MiB (not 2,560 MiB).
        let values = meta.kv_values(32_768, 0);
        assert_eq!(values, 10 * 2 * 512 * 32_768);
        assert_eq!(values * 2 / (1_024 * 1_024), 640);

        // Same calculation when a GGUF omits full_attention_interval on qwen35moe.
        let implicit = Header::new()
            .text("general.architecture", "qwen35moe")
            .u32("qwen35moe.block_count", 40)
            .u32("qwen35moe.attention.head_count", 16)
            .u32("qwen35moe.attention.head_count_kv", 2)
            .u32("qwen35moe.attention.key_length", 256)
            .u32("qwen35moe.attention.value_length", 256);
        let implicit_meta = parse_meta(&mut implicit.bytes().as_slice(), 0).unwrap();
        assert_eq!(implicit_meta.full_attention_interval, 4);
        assert_eq!(implicit_meta.kv_values(32_768, 0), values);

        // Per-layer head counts with 0 on linear layers also yield 640 MiB at 32K f16.
        let mut heads = vec![0i32; 40];
        for i in (3..40).step_by(4) {
            heads[i] = 2;
        }
        let per_layer = Header::new()
            .text("general.architecture", "qwen35")
            .u32("qwen35.block_count", 40)
            .u32("qwen35.attention.head_count", 16)
            .i32_array("qwen35.attention.head_count_kv", &heads)
            .u32("qwen35.attention.key_length", 256)
            .u32("qwen35.attention.value_length", 256);
        let per_layer_meta = parse_meta(&mut per_layer.bytes().as_slice(), 0).unwrap();
        assert_eq!(per_layer_meta.kv_values(32_768, 0), values);

        // A dense model of the same width stays at 2,560 MiB.
        let dense = Header::new()
            .text("general.architecture", "llama")
            .u32("llama.block_count", 40)
            .u32("llama.attention.head_count", 16)
            .u32("llama.attention.head_count_kv", 2)
            .u32("llama.attention.key_length", 256)
            .u32("llama.attention.value_length", 256);
        let dense_meta = parse_meta(&mut dense.bytes().as_slice(), 0).unwrap();
        assert_eq!(dense_meta.full_attention_interval, 0);
        assert_eq!(dense_meta.kv_values(32_768, 0) * 2 / (1_024 * 1_024), 2_560);
    }
}
