use std::path::{Path, PathBuf};

/// What a pinned model does in a transcription job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelTask {
    Recognition,
    Detection,
    Diarization,
}

impl ModelTask {
    #[must_use]
    pub fn japanese(self) -> &'static str {
        match self {
            Self::Recognition => "音声認識",
            Self::Detection => "音声区間検出",
            Self::Diarization => "話者分離",
        }
    }
}

/// One model file pinned to a Hugging Face repository revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatalogModel {
    pub slug: &'static str,
    pub label: &'static str,
    pub file: &'static str,
    pub repository: &'static str,
    pub revision: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub license: &'static str,
    pub upstream: &'static str,
    pub task: ModelTask,
    pub required: bool,
}

impl CatalogModel {
    /// The immutable URL of the pinned revision.
    #[must_use]
    pub fn download_url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            self.repository, self.revision, self.file
        )
    }

    /// The content-addressed path under the models folder.
    #[must_use]
    pub fn target_path(&self, models_folder: &Path) -> PathBuf {
        let (owner, name) = self
            .repository
            .split_once('/')
            .unwrap_or((self.repository, "model"));
        models_folder
            .join(format!("{owner}--{name}"))
            .join(self.sha256)
            .join(self.file)
    }

    #[must_use]
    pub fn part_path(&self, models_folder: &Path) -> PathBuf {
        self.target_path(models_folder)
            .with_file_name(format!("{}.part", self.file))
    }

    #[must_use]
    pub fn sidecar_path(&self, models_folder: &Path) -> PathBuf {
        self.target_path(models_folder)
            .with_file_name(format!("{}.json", self.sha256))
    }
}

/// The speech.cpp 0.20.3 model catalog.
pub const PINNED_MODELS: &[CatalogModel] = &[
    CatalogModel {
        slug: "haas-ja-v1.5",
        label: "Haas-ja-v1.5",
        file: "Haas-629M-ja-v1.5-Q8_0.gguf",
        repository: "sakasegawa/Haas-ja-v1.5-GGUF",
        revision: "ddee7137f2df76c246607664c136d2a29aba30a2",
        size: 683_840_800,
        sha256: "33e969d6609e7f511b2bdadbbe32630ce86ec68f179c9d8ee51639d07aea294b",
        license: "Apache-2.0",
        upstream: "https://huggingface.co/third-intelligence/Haas-ja-v1.5",
        task: ModelTask::Recognition,
        required: true,
    },
    CatalogModel {
        slug: "silero-vad-v6.2",
        label: "Silero VAD v6.2",
        file: "silero-vad-309K-v6.2-F32.gguf",
        repository: "sakasegawa/silero-vad-GGUF",
        revision: "7fcb7aa2a70c312f8579fc987b3e1cdecf9321ca",
        size: 1_238_624,
        sha256: "2fc312514e5fc4fa4ffd02b25c76a4853fa4130e8fb9777d01502183b01238cb",
        license: "MIT",
        upstream: "https://github.com/snakers4/silero-vad",
        task: ModelTask::Detection,
        required: true,
    },
    CatalogModel {
        slug: "diarization-99m",
        label: "Nemotron-3-Diarization",
        file: "Nemotron-3-Diarization-99M-Q8_0.gguf",
        repository: "sakasegawa/Nemotron-3-Diarization-GGUF",
        revision: "9096d41cb78bba7ac882b96d453e25239eac692b",
        size: 106_179_488,
        sha256: "336df6350dce2ea5ff06aa6e2b249d331a859ced13305fbb45c44bdb3c0abe20",
        license: "LicenseRef-OpenMDW-1.1",
        upstream: "https://huggingface.co/nvidia/Nemotron-3-Diarization",
        task: ModelTask::Diarization,
        required: true,
    },
    CatalogModel {
        slug: "haas-dialogue",
        label: "Haas dialogue 616M v1.0",
        file: "Haas-616M-ja-dialogue-v1.0-Q8_0.gguf",
        repository: "sakasegawa/Haas-ja-v1.0-dialogue-GGUF",
        revision: "9bae5028027c100f1541400de0d6c5c0ed30d2e5",
        size: 656_381_472,
        sha256: "6869ab9ecabf62709041282ddf4602531e16462f5377bb9ece1f5e01de4a0cdf",
        license: "Apache-2.0",
        upstream: "https://huggingface.co/dena-ai/Haas-ja-v1.0-dialogue",
        task: ModelTask::Recognition,
        required: false,
    },
    CatalogModel {
        slug: "parakeet-dialogue",
        label: "Parakeet 0.6B ja dialogue",
        file: "parakeet-tdt_ctc-0.6B-ja-dialogue-Q8_0.gguf",
        repository: "sakasegawa/parakeet-tdt_ctc-0.6b-ja-dialogue-GGUF",
        revision: "e61a8410766c464040e5c03bdafa75e39f885548",
        size: 661_012_608,
        sha256: "d0239343a9148010e54e55e24b703395a356a06d50980494b3f2d15ac26d3ab3",
        license: "CC-BY-4.0",
        upstream: "https://huggingface.co/dena-ai/parakeet-tdt_ctc-0.6b-ja-dialogue",
        task: ModelTask::Recognition,
        required: false,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_required_set_is_one_asr_one_vad_and_one_diarizer() {
        let required: Vec<&CatalogModel> = PINNED_MODELS.iter().filter(|m| m.required).collect();
        assert_eq!(required.len(), 3);
        assert!(required.iter().any(|m| m.task == ModelTask::Recognition));
        assert!(required.iter().any(|m| m.task == ModelTask::Detection));
        assert!(required.iter().any(|m| m.task == ModelTask::Diarization));
    }

    #[test]
    fn every_entry_is_a_valid_pinned_file() {
        for model in PINNED_MODELS {
            assert!(model.repository.contains('/'));
            assert_eq!(model.revision.len(), 40);
            assert!(model.revision.bytes().all(|b| b.is_ascii_hexdigit()));
            assert_eq!(model.sha256.len(), 64);
            assert!(model.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(model.size > 0);
            assert!(!model.license.is_empty());
            assert!(model.upstream.starts_with("https://"));
            assert!(model.file.ends_with(".gguf"));
            assert!(model.download_url().starts_with("https://huggingface.co/"));
            assert!(model.download_url().contains(model.revision));
            assert!(model.download_url().ends_with(&model.file));
        }
    }

    #[test]
    fn target_and_sidecar_are_under_owner_and_sha256() {
        let root = Path::new("/models");
        for model in PINNED_MODELS {
            let target = model.target_path(root);
            let text = target.to_string_lossy().replace('\\', "/");
            let (owner, name) = model.repository.split_once('/').unwrap();
            assert!(text.starts_with(&format!("/models/{owner}--{name}/{}", model.sha256)));
            assert!(text.ends_with(model.file));
            assert_eq!(
                model.sidecar_path(root),
                target.with_file_name(format!("{}.json", model.sha256))
            );
            assert_eq!(
                model.part_path(root),
                target.with_file_name(format!("{}.part", model.file))
            );
        }
    }
}
