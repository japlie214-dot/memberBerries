use ort::{
    session::{builder::GraphOptimizationLevel, Session},
    tensor::TensorElementType,
    value::{DynTensor, Tensor, ValueType},
};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};
use tokenizers::{utils::truncation::TruncationParams, Tokenizer};

pub const MODEL_ID: &str =
    "onnx-community/embeddinggemma-2-ONNX@daa72c51243991dfcaf9f9137d2c573d8f7790c0-q4";
pub const DOC_PREFIX: &str = "title: ";
pub const QUERY_PREFIX: &str = "task: search result | query: ";
const MAX_TOKENS: usize = 8192;
const QUERY_MAX_TOKENS: usize = 512;

/// Highest default thread count: more threads than this stopped paying for themselves in
/// the measurements (evidence/t038-embedding-threads.md).
pub const MAX_DEFAULT_THREADS: usize = 8;

/// Default ONNX Runtime threads for one embedding on a machine with `physical_cores`:
/// half of the physical cores, at least 2, never above `MAX_DEFAULT_THREADS`.
pub fn default_threads(physical_cores: usize) -> usize {
    (physical_cores / 2).clamp(2, MAX_DEFAULT_THREADS)
}

/// Threads ONNX Runtime may use inside one embedding: `MEMB_EMBED_THREADS` (1 to 64, also
/// set from `embeddings.threads`) when valid, else `default_threads` for this machine.
pub fn intra_threads() -> usize {
    std::env::var("MEMB_EMBED_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| (1..=64).contains(n))
        .unwrap_or_else(|| default_threads(memb_win::probe_hardware().physical_cores))
}

fn tokens(values: &[u32], query: bool) -> Vec<i64> {
    let mut values: Vec<i64> = values.iter().map(|&v| i64::from(v)).collect();
    if query && values.len() > QUERY_MAX_TOKENS {
        let head = QUERY_MAX_TOKENS * 30 / 100;
        let tail = QUERY_MAX_TOKENS - head;
        values.drain(head..values.len() - tail);
    }
    values
}

/// The two ONNX variants the loader accepts (one per model directory): the 4-bit one and
/// the 8-bit one. The directory decides; the file names and sizes are part of the identity.
const VARIANTS: [[&str; 3]; 2] = [
    [
        "tokenizer.json",
        "onnx/model_q4.onnx",
        "onnx/model_q4.onnx_data",
    ],
    [
        "tokenizer.json",
        "onnx/model_quantized.onnx",
        "onnx/model_quantized.onnx_data",
    ],
];

/// The files of the variant present in `directory` (the 4-bit one when neither is, so
/// that a missing model is reported by its default file names).
fn files(directory: &Path) -> &'static [&'static str; 3] {
    VARIANTS
        .iter()
        .find(|v| directory.join(v[1]).is_file())
        .unwrap_or(&VARIANTS[0])
}
// Increment when tokenization, pooling, normalization or output semantics change.
const CONTRACT: &str =
    "gemma-text-v2:document-title-text:sentence_embedding:l2:query-head30-tail70-512";

type FileStamp = Vec<(u64, SystemTime)>;
fn file_stamp(directory: &Path) -> Result<FileStamp, String> {
    files(directory)
        .iter()
        .map(|file| {
            let meta = std::fs::metadata(directory.join(file))
                .map_err(|e| format!("model file {file}: {e}"))?;
            if !meta.is_file() {
                return Err(format!("model file {file} is not a file"));
            }
            Ok((meta.len(), meta.modified().map_err(|e| e.to_string())?))
        })
        .collect()
}
fn model_identity(directory: &Path) -> Result<String, String> {
    let mut hash = Sha256::new();
    hash.update(CONTRACT.as_bytes());
    hash.update(DOC_PREFIX.as_bytes());
    hash.update(QUERY_PREFIX.as_bytes());
    hash.update((MAX_TOKENS as u64).to_le_bytes());
    hash.update((QUERY_MAX_TOKENS as u64).to_le_bytes());
    for file in files(directory) {
        hash.update(file.as_bytes());
        let mut reader = std::fs::File::open(directory.join(file)).map_err(|e| e.to_string())?;
        hash.update(
            reader
                .metadata()
                .map_err(|e| e.to_string())?
                .len()
                .to_le_bytes(),
        );
        let mut buffer = [0u8; 65536];
        loop {
            let n = reader.read(&mut buffer).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
    }
    Ok(format!("gemma-sha256-{:x}", hash.finalize()))
}
/// Whether ONNX Runtime keeps its CPU memory arena (`MEMB_EMBED_CPU_ARENA=1`). The arena
/// is off by default: it grows to the largest input ever seen and never gives memory back
/// (691 MiB after a few long documents, none returned when the model was unloaded), and
/// the memory-pattern cache that goes with it only helps fixed shapes (T037).
pub fn cpu_arena() -> bool {
    arena_enabled(std::env::var("MEMB_EMBED_CPU_ARENA").ok().as_deref())
}

fn arena_enabled(value: Option<&str>) -> bool {
    value == Some("1")
}

struct Model {
    tokenizer: Tokenizer,
    session: Session,
    identity: String,
    stamp: FileStamp,
}
/// Lazily loads a caller-specified local model; inference never uses the network.
pub struct GemmaEmbedder {
    directory: PathBuf,
    model: crate::idle::IdleSlot<Model>,
}
impl GemmaEmbedder {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            model: crate::idle::IdleSlot::new(),
        }
    }

    /// Drops the loaded model if it has been unused for `idle` (its memory is returned;
    /// the next embedding loads it again). True if it was dropped.
    pub fn unload_if_idle(&self, idle: std::time::Duration) -> bool {
        self.model.unload_if_idle(idle, std::time::Instant::now())
    }

    /// Drops the loaded model now. True if one was loaded.
    pub fn unload(&self) -> bool {
        self.model.unload()
    }

    pub fn is_loaded(&self) -> bool {
        self.model.is_loaded()
    }
    fn load(&self) -> Result<Model, String> {
        let stamp = file_stamp(&self.directory)?;
        let identity = model_identity(&self.directory)?;
        let mut tokenizer = Tokenizer::from_file(self.directory.join("tokenizer.json"))
            .map_err(|e| e.to_string())?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: MAX_TOKENS,
                ..Default::default()
            }))
            .map_err(|e| e.to_string())?;
        let session = Session::builder()
            .map_err(|e| e.to_string())?
            .with_intra_threads(intra_threads())
            .map_err(|e| e.to_string())?
            .with_inter_threads(1)
            .map_err(|e| e.to_string())?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| e.to_string())?
            .with_execution_providers([ort::ep::CPU::default()
                .with_arena_allocator(cpu_arena())
                .build()])
            .map_err(|e| e.to_string())?
            .with_memory_pattern(cpu_arena())
            .map_err(|e| e.to_string())?
            .commit_from_file(self.directory.join(files(&self.directory)[1]))
            .map_err(|e| format!("cannot load ONNX model: {e}"))?;
        if file_stamp(&self.directory)? != stamp {
            return Err("model files changed while loading".into());
        }
        Ok(Model {
            tokenizer,
            session,
            identity,
            stamp,
        })
    }
    pub fn embed_query(&self, text: &str) -> Result<Vec<f32>, String> {
        self.embed_tagged(text, true).map(|(_, v)| v)
    }
    pub fn embed_document(&self, text: &str) -> Result<Vec<f32>, String> {
        self.embed_tagged(text, false).map(|(_, v)| v)
    }
    pub fn embed_tagged(&self, text: &str, query: bool) -> Result<(String, Vec<f32>), String> {
        self.model
            .with(|| self.load(), |model| self.infer(model, text, query))
    }
    fn infer(
        &self,
        model: &mut Model,
        text: &str,
        query: bool,
    ) -> Result<(String, Vec<f32>), String> {
        if file_stamp(&self.directory)? != model.stamp {
            return Err("model files changed; restart to reload".into());
        }
        let Model {
            tokenizer,
            session,
            identity,
            ..
        } = model;
        let truncation = tokenizer.get_truncation().cloned();
        if query {
            tokenizer.with_truncation(None).map_err(|e| e.to_string())?;
        }
        let encoding = tokenizer.encode(
            format!("{}{text}", if query { QUERY_PREFIX } else { DOC_PREFIX }),
            true,
        );
        if query {
            tokenizer
                .with_truncation(truncation)
                .map_err(|e| e.to_string())?;
        }
        let encoding = encoding.map_err(|e| e.to_string())?;
        let ids = tokens(encoding.get_ids(), query);
        let len = ids.len();
        let mut inputs: Vec<(String, DynTensor)> = Vec::new();
        for input in session.inputs() {
            let ValueType::Tensor { ty, shape, .. } = input.dtype() else {
                return Err(format!("unsupported ONNX input {}", input.name()));
            };
            let tensor = if input.name().ends_with("_features") && *ty == TensorElementType::Float32
            {
                let dims: Vec<i64> = shape.iter().map(|&n| if n < 0 { 0 } else { n }).collect();
                Tensor::<f32>::new(session.allocator(), dims)
                    .map_err(|e| e.to_string())?
                    .upcast()
            } else {
                let values = match input.name() {
                    "input_ids" => ids.clone(),
                    "attention_mask" => tokens(encoding.get_attention_mask(), query),
                    "position_ids" => (0..len as i64).collect(),
                    "token_type_ids" => tokens(encoding.get_type_ids(), query),
                    "global_attention_mask" => vec![0; len],
                    name => return Err(format!("unsupported ONNX input {name}")),
                };
                match ty {
                    TensorElementType::Int64 => Tensor::from_array(([1usize, len], values))
                        .map_err(|e| e.to_string())?
                        .upcast(),
                    TensorElementType::Int32 => Tensor::from_array((
                        [1usize, len],
                        values.iter().map(|&v| v as i32).collect::<Vec<_>>(),
                    ))
                    .map_err(|e| e.to_string())?
                    .upcast(),
                    _ => return Err(format!("unsupported ONNX dtype for {}", input.name())),
                }
            };
            inputs.push((input.name().to_owned(), tensor));
        }
        let outputs = session
            .run(inputs)
            .map_err(|e| format!("ONNX inference failed: {e}"))?;
        let (shape, data) = outputs
            .get("sentence_embedding")
            .ok_or("missing sentence_embedding")?
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?;
        if shape.len() != 2 || shape[0] != 1 || data.is_empty() {
            return Err("invalid embedding shape".into());
        }
        let norm = data.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm == 0.0 || !norm.is_finite() || data.iter().any(|v| !v.is_finite()) {
            return Err("invalid embedding vector".into());
        }
        Ok((identity.clone(), data.iter().map(|v| v / norm).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_cpu_arena_is_off_unless_asked_for() {
        assert!(!arena_enabled(None));
        assert!(!arena_enabled(Some("0")));
        assert!(!arena_enabled(Some("true")));
        assert!(arena_enabled(Some("1")));
    }

    #[test]
    fn query_truncation_preserves_head_and_tail() {
        let values: Vec<u32> = (0..1000).collect();
        let capped = tokens(&values, true);
        assert_eq!(capped.len(), 512);
        assert_eq!(capped[152], 152);
        assert_eq!(capped[153], 641);
        assert_eq!(tokens(&values, false).len(), 1000);
        assert_eq!(
            tokens(&values[..400], true).len(),
            400,
            "a query under the budget is untouched"
        );
    }
    #[test]
    fn identity_changes_for_each_model_file() {
        let dir = std::env::temp_dir().join(format!("memb-gemma-identity-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("onnx")).unwrap();
        for file in VARIANTS[0] {
            std::fs::write(dir.join(file), b"synthetic").unwrap();
        }
        let initial = model_identity(&dir).unwrap();
        assert_eq!(initial, model_identity(&dir).unwrap());
        for file in VARIANTS[0] {
            std::fs::write(dir.join(file), b"changed synthetic").unwrap();
            assert_ne!(initial, model_identity(&dir).unwrap());
            std::fs::write(dir.join(file), b"synthetic").unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn the_variant_present_in_a_directory_decides_which_files_are_used() {
        let base = std::env::temp_dir().join(format!("memb-gemma-variant-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (q4, q8, none) = (base.join("q4"), base.join("q8"), base.join("none"));
        for (dir, variant) in [(&q4, 0), (&q8, 1)] {
            std::fs::create_dir_all(dir.join("onnx")).unwrap();
            for file in VARIANTS[variant] {
                std::fs::write(dir.join(file), b"same bytes").unwrap();
            }
        }
        std::fs::create_dir_all(&none).unwrap();
        assert_eq!(files(&q4)[1], "onnx/model_q4.onnx");
        assert_eq!(files(&q8)[1], "onnx/model_quantized.onnx");
        assert_eq!(
            files(&none)[1],
            "onnx/model_q4.onnx",
            "a missing model is reported by the default names"
        );
        assert!(file_stamp(&q8).is_ok() && file_stamp(&none).is_err());
        // Identical bytes in the two variants still give different identities (so vectors never mix).
        assert_ne!(model_identity(&q4).unwrap(), model_identity(&q8).unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn default_threads_is_half_the_cores_between_2_and_8() {
        let got: Vec<usize> = [1, 2, 4, 8, 12, 16, 64]
            .iter()
            .map(|c| default_threads(*c))
            .collect();
        assert_eq!(got, [2, 2, 2, 4, 6, 8, 8]);
        assert!((2..=MAX_DEFAULT_THREADS)
            .contains(&default_threads(memb_win::probe_hardware().physical_cores)));
    }
    #[test]
    fn missing_model_returns_error() {
        assert!(GemmaEmbedder::new(PathBuf::from("missing-synthetic-model"))
            .embed_query("synthetic")
            .is_err());
    }
    #[test]
    #[ignore = "requires MEMB_TEST_GEMMA_DIR with pinned local model"]
    fn real_model_inference() {
        let embedder = GemmaEmbedder::new(PathBuf::from(
            std::env::var_os("MEMB_TEST_GEMMA_DIR").unwrap(),
        ));
        let q = embedder.embed_query("bright red apple").unwrap();
        let d = embedder
            .embed_document("scarlet apples are fresh fruit")
            .unwrap();
        assert_eq!(q.len(), d.len());
        assert!(q.len() > 100);
        assert!((q.iter().map(|v| v * v).sum::<f32>() - 1.0).abs() < 1e-4);
        assert!(q.iter().zip(&d).map(|(a, b)| a * b).sum::<f32>() > 0.25);
    }
}
