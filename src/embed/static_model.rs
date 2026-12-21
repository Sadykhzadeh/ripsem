//! Static embeddings: one learned vector per token, averaged over a text. No
//! network runs when a text is embedded, so a chunk costs a tokenisation and a
//! few hundred additions, and the ONNX runtime is not used at all.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use safetensors::{Dtype, SafeTensors};
use tokenizers::Tokenizer;

use super::Embedder;
use crate::cli::show_path;
use crate::model::StaticModel;

pub struct StaticEmbedder {
    tokenizer: Tokenizer,
    table: Vec<f32>,
    dims: usize,
    unknown: Option<u32>,
}

impl StaticEmbedder {
    /// Loads the model at its pinned revision, downloading it into `cache` on
    /// first use. The weights are checked against their published size and
    /// SHA-256 once, when they are first seen; a file that does not match is
    /// removed so the next run fetches it again.
    pub fn new(model: &StaticModel, cache: &Path) -> Result<Self> {
        let (tokenizer, weights) = fetch(model, cache).with_context(|| {
            format!(
                "could not load the model {} from {}; it is downloaded on first use, \
                 so check the network, or run `ripsem model backend hash` to search without it",
                model.repo,
                show_path(cache)
            )
        })?;
        let bytes = std::fs::read(&weights).with_context(|| show_path(&weights))?;
        Self::from_parts(&tokenizer, &bytes)
    }

    fn from_parts(tokenizer: &Path, weights: &[u8]) -> Result<Self> {
        let tokenizer = Tokenizer::from_file(tokenizer)
            .map_err(|e| anyhow!("tokenizer {}: {e}", show_path(tokenizer)))?;
        let tensors = SafeTensors::deserialize(weights).context("model.safetensors")?;
        let embeddings = tensors
            .tensor("embeddings")
            .context("model.safetensors has no embeddings tensor")?;
        let [rows, dims]: [usize; 2] = embeddings
            .shape()
            .try_into()
            .map_err(|_| anyhow!("the embeddings tensor is not two-dimensional"))?;
        let raw = embeddings.data();
        let table: Vec<f32> = match embeddings.dtype() {
            Dtype::F32 => raw
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&b| f32::from_le_bytes(b))
                .collect(),
            Dtype::F16 => raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&b| half_to_f32(u16::from_le_bytes(b)))
                .collect(),
            other => bail!("unsupported embeddings type {other:?}"),
        };
        if table.len() != rows * dims {
            bail!(
                "the embeddings tensor holds {} values, expected {}",
                table.len(),
                rows * dims
            );
        }
        let unknown = tokenizer.token_to_id("[UNK]");
        Ok(Self {
            tokenizer,
            table,
            dims,
            unknown,
        })
    }

    fn embed_one(&self, text: &str) -> Result<Vec<f32>> {
        let encoding = self
            .tokenizer
            .encode_fast(text, false)
            .map_err(|e| anyhow!("tokenizer: {e}"))?;
        let mut sum = vec![0f32; self.dims];
        for &id in encoding.get_ids() {
            if Some(id) == self.unknown {
                continue;
            }
            let start = id as usize * self.dims;
            let Some(row) = self.table.get(start..start + self.dims) else {
                continue;
            };
            for (s, v) in sum.iter_mut().zip(row) {
                *s += v;
            }
        }
        let norm = sum.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 {
            sum.iter_mut().for_each(|v| *v /= norm);
        }
        Ok(sum)
    }
}

/// An IEEE half-precision number as a single-precision one.
fn half_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exponent = u32::from((bits >> 10) & 0x1f);
    let fraction = u32::from(bits & 0x3ff);
    let out = match (exponent, fraction) {
        (0, 0) => sign,
        (0, _) => {
            // A subnormal: scale the fraction by 2^-24.
            let value = fraction as f32 * (1.0 / 16_777_216.0);
            return if sign == 0 { value } else { -value };
        }
        (0x1f, _) => sign | 0x7f80_0000 | (fraction << 13),
        _ => sign | ((exponent + 112) << 23) | (fraction << 13),
    };
    f32::from_bits(out)
}

fn fetch(model: &StaticModel, cache: &Path) -> Result<(PathBuf, PathBuf)> {
    use hf_hub::{Repo, RepoType};
    std::fs::create_dir_all(cache)
        .with_context(|| format!("creating the model cache {}", show_path(cache)))?;
    let api = hf_hub::api::sync::ApiBuilder::new()
        .with_cache_dir(cache.to_path_buf())
        .with_progress(true)
        .build()?;
    let repo = api.repo(Repo::with_revision(
        model.repo.to_string(),
        RepoType::Model,
        model.revision.to_string(),
    ));
    let tokenizer = repo.get("tokenizer.json")?;
    let weights = repo.get("model.safetensors")?;
    verify(&weights, model)?;
    Ok((tokenizer, weights))
}

/// Checks the weights against the pinned size and SHA-256. A file that passed
/// once leaves a marker beside it, so the hash is not computed for every
/// search.
fn verify(weights: &Path, model: &StaticModel) -> Result<()> {
    let mut marker = weights.as_os_str().to_owned();
    marker.push(".verified");
    let marker = PathBuf::from(marker);
    let size = std::fs::metadata(weights)?.len();
    if size == model.bytes && marker.exists() {
        return Ok(());
    }
    let digest = match size == model.bytes {
        true => hex(&hmac_sha256::Hash::hash(&std::fs::read(weights)?)),
        false => String::new(),
    };
    if digest != model.sha256 {
        let _ = std::fs::remove_file(weights);
        bail!(
            "{} does not match the pinned {} ({} bytes, sha256 {}); it was removed, run the command again to download it",
            show_path(weights),
            model.repo,
            model.bytes,
            model.sha256
        );
    }
    let _ = std::fs::write(&marker, &digest);
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Embedder for StaticEmbedder {
    fn dims(&self) -> usize {
        self.dims
    }

    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        use rayon::prelude::*;
        texts.par_iter().map(|t| self.embed_one(t)).collect()
    }

    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        self.embed_one(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::collections::HashMap;

    const TOKENIZER: &str = r###"{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],
        "normalizer":{"type":"BertNormalizer","clean_text":true,"handle_chinese_chars":true,"strip_accents":null,"lowercase":true},
        "pre_tokenizer":{"type":"BertPreTokenizer"},"post_processor":null,
        "decoder":{"type":"WordPiece","prefix":"##","cleanup":true},
        "model":{"type":"WordPiece","unk_token":"[UNK]","continuing_subword_prefix":"##","max_input_chars_per_word":100,
        "vocab":{"[UNK]":0,"parse":1,"header":2}}}"###;

    fn weights(dtype: Dtype, rows: &[[f32; 2]]) -> Vec<u8> {
        let data: Vec<u8> = rows
            .iter()
            .flatten()
            .flat_map(|v| match dtype {
                Dtype::F16 => f32_to_half(*v).to_le_bytes().to_vec(),
                _ => v.to_le_bytes().to_vec(),
            })
            .collect();
        let view = safetensors::tensor::TensorView::new(dtype, vec![rows.len(), 2], &data).unwrap();
        safetensors::serialize(HashMap::from([("embeddings", view)]), None).unwrap()
    }

    fn f32_to_half(v: f32) -> u16 {
        // Only values exactly representable in half precision are used here.
        let bits = v.to_bits();
        if v == 0.0 {
            return (bits >> 16) as u16;
        }
        let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
        ((bits >> 16) & 0x8000) as u16 | ((exponent as u16) << 10) | ((bits >> 13) & 0x3ff) as u16
    }

    fn embedder(dtype: Dtype) -> (TempDir, StaticEmbedder) {
        let dir = TempDir::new();
        dir.write("tokenizer.json", TOKENIZER);
        let rows = [[0.0, 0.0], [3.0, 0.0], [0.0, 4.0]];
        let e =
            StaticEmbedder::from_parts(&dir.path().join("tokenizer.json"), &weights(dtype, &rows))
                .unwrap();
        (dir, e)
    }

    #[test]
    fn a_text_is_the_normalised_mean_of_its_token_vectors() {
        for dtype in [Dtype::F32, Dtype::F16] {
            let (_dir, e) = embedder(dtype);
            assert_eq!(e.dims(), 2);
            assert_eq!(e.embed_query("Parse").unwrap(), vec![1.0, 0.0]);
            let both = e.embed_query("parse header").unwrap();
            assert!(
                (both[0] - 0.6).abs() < 1e-6 && (both[1] - 0.8).abs() < 1e-6,
                "{both:?}"
            );
            // A word the vocabulary lacks adds nothing.
            assert_eq!(e.embed_query("parse zzz").unwrap(), vec![1.0, 0.0]);
            assert_eq!(e.embed_query("zzz").unwrap(), vec![0.0, 0.0]);
        }
    }

    #[test]
    fn half_precision_numbers_read_back_exactly() {
        for v in [0.0f32, 1.0, -2.5, 0.15625, 65504.0] {
            assert_eq!(half_to_f32(f32_to_half(v)), v);
        }
        assert_eq!(half_to_f32(1), 2f32.powi(-24));
        assert!(half_to_f32(0x7c00).is_infinite());
    }

    #[test]
    fn weights_that_do_not_match_the_pin_are_removed() {
        let dir = TempDir::new();
        dir.write("model.safetensors", "not the model");
        let model = crate::model::static_model("potion-code-16M-v2").unwrap();
        let err = verify(&dir.path().join("model.safetensors"), &model).unwrap_err();
        assert!(
            format!("{err:#}").contains("does not match the pinned"),
            "{err:#}"
        );
        assert!(!dir.path().join("model.safetensors").exists());
    }

    #[test]
    fn the_hash_of_the_pin_is_hex_of_the_right_length() {
        let model = crate::model::static_model("potion-code-16M-v2").unwrap();
        assert_eq!(model.sha256.len(), 64);
        assert!(model.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(hex(&[0, 255]), "00ff");
    }
}
