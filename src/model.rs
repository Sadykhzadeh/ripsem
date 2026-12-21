#[derive(Debug, Clone, Copy)]
pub struct ModelInfo {
    pub id: &'static str,
    pub dims: usize,
    pub disk_mb: u32,
    pub multilingual: bool,
    pub note: &'static str,
}

pub const DEFAULT_MODEL: &str = "bge-small-en-v1.5";

pub fn catalog() -> &'static [ModelInfo] {
    &[
        ModelInfo {
            id: "bge-small-en-v1.5",
            dims: 384,
            disk_mb: 133,
            multilingual: false,
            note: "Default.",
        },
        ModelInfo {
            id: "all-MiniLM-L6-v2",
            dims: 384,
            disk_mb: 90,
            multilingual: false,
            note: "Smallest and fastest to embed.",
        },
        ModelInfo {
            id: "bge-base-en-v1.5",
            dims: 768,
            disk_mb: 436,
            multilingual: false,
            note: "Larger English model.",
        },
        ModelInfo {
            id: "multilingual-e5-small",
            dims: 384,
            disk_mb: 470,
            multilingual: true,
            note: "Queries and comments in other languages.",
        },
        ModelInfo {
            id: "nomic-embed-text-v1.5",
            dims: 768,
            disk_mb: 550,
            multilingual: false,
            note: "Larger English model, the most memory to index.",
        },
        ModelInfo {
            id: "jina-embeddings-v2-base-code",
            dims: 768,
            disk_mb: 644,
            multilingual: false,
            note: "Trained on code in 30 languages; the largest download.",
        },
        ModelInfo {
            id: "potion-code-16M-v2",
            dims: 256,
            disk_mb: 32,
            multilingual: false,
            note: "Static code model: indexes in seconds, no ONNX runtime.",
        },
    ]
}

pub fn find(id: &str) -> Option<&'static ModelInfo> {
    catalog().iter().find(|m| m.id == id)
}

/// A static model: a table with one vector per token, averaged over a text.
/// It runs without the ONNX runtime. The revision, size and SHA-256 pin the
/// files that were measured, so a changed upstream repository is not loaded.
#[derive(Debug, Clone, Copy)]
pub struct StaticModel {
    pub repo: &'static str,
    pub revision: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

/// The static model a catalogue id names, if it is one.
pub fn static_model(id: &str) -> Option<StaticModel> {
    match id {
        // MIT licence.
        "potion-code-16M-v2" => Some(StaticModel {
            repo: "minishlab/potion-code-16M-v2",
            revision: "e9d2a44ca6a05ac6685f3b23709ea57eb7352d5b",
            bytes: 32_490_072,
            sha256: "75cf7a6c2171b230ad19b1e7d8e0b1aee86da5a02af8e7cacedd9921d227623c",
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_readme_table_has_each_model_with_its_size_and_dimensions() {
        let readme = include_str!("../README.md");
        for info in catalog() {
            let row = format!("| {} | {} | ~{} MB |", info.id, info.dims, info.disk_mb);
            assert!(
                readme.contains(&row),
                "README model table has no row `{row}`"
            );
        }
        let default = readme
            .lines()
            .find(|line| line.ends_with("| default |"))
            .expect("README marks the default model");
        assert!(
            default.starts_with(&format!("| {DEFAULT_MODEL} |")),
            "{default}"
        );
    }
}
