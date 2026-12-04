//! Candle Qwen3-ASR. The small GGUF selects an adjacent model directory;
//! Silero supplies the segment boundaries returned to the desktop.
use std::{
    ffi::{CStr, CString},
    path::{Component, Path, PathBuf},
    ptr,
};

use anyhow::{ensure, Context as _, Result};
use candle_core::Device;
use ggml_rs_sys as sys;
use qwen3_asr::AsrInference;
use whisper_rs::{Segment, StreamCallbacks, TranscribeOptions, TranscribeResult};

use crate::engine::{gguf_capabilities, region_vad, EngineCapabilities};

pub const ARCHITECTURE: &str = "qwen3_asr";

#[derive(Debug)]
pub struct Pointer {
    pub model_dir: PathBuf,
    pub languages: Vec<String>,
}

struct Metadata(*mut sys::gguf_context);

impl Drop for Metadata {
    fn drop(&mut self) {
        unsafe { sys::gguf_free(self.0) };
    }
}

impl Metadata {
    fn key(&self, name: &CStr, kind: sys::gguf_type) -> Result<i64> {
        let id = unsafe { sys::gguf_find_key(self.0, name.as_ptr()) };
        ensure!(id >= 0, "missing GGUF key {}", name.to_string_lossy());
        ensure!(
            unsafe { sys::gguf_get_kv_type(self.0, id) } == kind,
            "incorrect type for GGUF key {}",
            name.to_string_lossy()
        );
        Ok(id)
    }

    fn string(&self, name: &CStr) -> Result<&str> {
        let id = self.key(name, sys::gguf_type_GGUF_TYPE_STRING)?;
        Ok(unsafe { CStr::from_ptr(sys::gguf_get_val_str(self.0, id)) }.to_str()?)
    }

    fn languages(&self) -> Result<Vec<String>> {
        let id = self.key(c"general.languages", sys::gguf_type_GGUF_TYPE_ARRAY)?;
        ensure!(
            unsafe { sys::gguf_get_arr_type(self.0, id) } == sys::gguf_type_GGUF_TYPE_STRING,
            "general.languages must be an array of strings"
        );
        (0..unsafe { sys::gguf_get_arr_n(self.0, id) })
            .map(|i| {
                Ok(unsafe { CStr::from_ptr(sys::gguf_get_arr_str(self.0, id, i)) }
                    .to_str()?
                    .to_owned())
            })
            .collect()
    }
}

pub fn read_pointer(path: &str) -> Result<Pointer> {
    let c_path = CString::new(path)?;
    let params = sys::gguf_init_params {
        no_alloc: true,
        ctx: ptr::null_mut(),
    };
    let gguf = unsafe { sys::gguf_init_from_file(c_path.as_ptr(), params) };
    ensure!(!gguf.is_null(), "failed to read Qwen GGUF pointer {path}");
    let meta = Metadata(gguf);
    ensure!(
        meta.string(c"general.architecture")? == ARCHITECTURE,
        "expected {ARCHITECTURE} pointer"
    );
    let relative = Path::new(meta.string(c"qwen3_asr.model_dir")?);
    ensure!(
        relative.components().any(|c| matches!(c, Component::Normal(_)))
            && relative
                .components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
        "qwen3_asr.model_dir must name a directory relative to its GGUF pointer"
    );
    let model_dir = Path::new(path).with_file_name(relative);
    ensure!(model_dir.is_dir(), "missing Qwen model directory {}", model_dir.display());
    for name in ["config.json", "tokenizer.json"] {
        let file = model_dir.join(name);
        ensure!(file.is_file(), "missing Qwen model file {}", file.display());
    }
    Ok(Pointer {
        model_dir,
        languages: meta.languages()?,
    })
}

pub fn capabilities(languages: Vec<String>) -> EngineCapabilities {
    gguf_capabilities("qwen3-asr", languages, true)
}

pub struct Qwen3Asr {
    inference: AsrInference,
    languages: Vec<String>,
    on_gpu: bool,
}

impl Qwen3Asr {
    pub fn load(path: &str, no_gpu: bool) -> Result<Self> {
        let pointer = read_pointer(path)?;
        let device = if no_gpu { Device::Cpu } else { qwen3_asr::best_device() };
        let on_gpu = matches!(device, Device::Metal(_) | Device::Cuda(_));
        tracing::info!(?device, "Loading Qwen3-ASR");
        let inference = AsrInference::load(&pointer.model_dir, device)
            .with_context(|| format!("failed to load Qwen3-ASR from {}", pointer.model_dir.display()))?;
        Ok(Self {
            inference,
            languages: pointer.languages,
            on_gpu,
        })
    }

    pub fn on_gpu(&self) -> bool {
        self.on_gpu
    }

    pub fn capabilities(&self) -> EngineCapabilities {
        capabilities(self.languages.clone())
    }

    pub fn transcribe(
        &self,
        vad: &mut Option<(String, vad_rs::Vad)>,
        samples: &[f32],
        options: TranscribeOptions,
        mut callbacks: StreamCallbacks<'_>,
    ) -> Result<TranscribeResult> {
        ensure!(!options.translate, "Qwen3-ASR does not support translation");
        if options.prompt.is_some() {
            tracing::warn!("Qwen3-ASR ignores the text prompt");
        }
        let language = if options.detect_language {
            None
        } else {
            options.language.as_deref().and_then(iso_to_name)
        };
        let mut check_abort = || -> Result<()> {
            if callbacks.should_abort.as_mut().is_some_and(|f| f()) {
                return Err(whisper_rs::Error::Aborted.into());
            }
            Ok(())
        };
        check_abort()?;
        // Without word timings, duplicated words in overlapping cuts cannot be aligned.
        let settings = vad_rs::Options {
            overlap_ms: 0,
            ..vad_rs::Options::regions()
        };
        let vad = region_vad(vad, options.vad_model_path.as_deref(), "Qwen3-ASR", settings)?;
        let mut result = TranscribeResult::default();
        for region in vad.segments(samples)? {
            check_abort()?;
            let end = region.end_sample;
            let audio = &samples[region.start_sample..end];
            let mut opts = qwen3_asr::TranscribeOptions::default();
            opts.language = language.map(str::to_owned);
            opts.max_new_tokens = (8 * audio.len()).div_ceil(vad_rs::SAMPLE_RATE).max(512);
            let output = self
                .inference
                .transcribe_samples(audio, opts)
                .context("Qwen3-ASR inference failed")?;
            check_abort()?;
            if language.is_none() {
                tracing::debug!(language = %output.language, "Qwen3-ASR detected region language");
            }
            let text = transcript_text(&output.text);
            if !text.is_empty() {
                let segment = Segment {
                    start: region.start_centiseconds(),
                    end: (end / (vad_rs::SAMPLE_RATE / 100)) as i64,
                    text: text.to_owned(),
                    no_speech_prob: 0.0,
                    words: vec![],
                };
                if let Some(f) = &mut callbacks.on_segment {
                    f(segment.clone());
                }
                result.segments.push(segment);
            }
            if end < samples.len() {
                if let Some(f) = &mut callbacks.on_progress {
                    f((100 * end / samples.len()) as i32);
                }
            }
        }
        check_abort()?;
        if let Some(f) = &mut callbacks.on_progress {
            f(100);
        }
        Ok(result)
    }
}

// The crate returns raw decoded text in forced-language mode. With the model's
// own tokenizer, its transcript separator can survive decoding as literal text.
fn transcript_text(decoded: &str) -> &str {
    let text = decoded.trim();
    text.strip_prefix("<asr_text>").unwrap_or(text).trim_start()
}

fn iso_to_name(iso: &str) -> Option<&'static str> {
    let base = iso.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    Some(match base.as_str() {
        "zh" => "Chinese",
        "yue" => "Cantonese",
        "en" => "English",
        "ja" => "Japanese",
        "ko" => "Korean",
        "ar" => "Arabic",
        "cs" => "Czech",
        "da" => "Danish",
        "de" => "German",
        "el" => "Greek",
        "es" => "Spanish",
        "fa" => "Persian",
        "fi" => "Finnish",
        "fr" => "French",
        "hi" => "Hindi",
        "hu" => "Hungarian",
        "id" => "Indonesian",
        "it" => "Italian",
        "mk" => "Macedonian",
        "ms" => "Malay",
        "nl" => "Dutch",
        "pl" => "Polish",
        "pt" => "Portuguese",
        "ro" => "Romanian",
        "ru" => "Russian",
        "sv" => "Swedish",
        "th" => "Thai",
        "tl" | "fil" => "Filipino",
        "tr" => "Turkish",
        "vi" => "Vietnamese",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_a_leading_transcript_separator_only() {
        assert_eq!(transcript_text(" <asr_text> 看站 "), "看站");
        assert_eq!(transcript_text("看站"), "看站");
        assert_eq!(transcript_text("<asr_text>"), "");
        assert_eq!(transcript_text("the <asr_text> tag"), "the <asr_text> tag");
    }

    #[test]
    fn accepts_vibe_language_codes_and_defaults_to_detection() {
        for (tag, expected) in [
            ("zh", "Chinese"),
            ("zh-Hant", "Chinese"),
            ("yue", "Cantonese"),
            ("EN_us", "English"),
            ("ja", "Japanese"),
            ("ko", "Korean"),
        ] {
            assert_eq!(iso_to_name(tag), Some(expected));
        }
        assert_eq!(iso_to_name("auto"), None);
        assert_eq!(iso_to_name("unknown"), None);
    }
}
