# /// script
# requires-python = ">=3.12"
# dependencies = [
#     "gguf==0.19.0",
#     "huggingface-hub==0.36.0",
#     "tokenizers==0.22.2",
# ]
# ///
"""Download Qwen3-ASR weights and publish a metadata-only GGUF beside them."""

import argparse
import json
from pathlib import Path
from tempfile import TemporaryDirectory

from gguf import GGUFWriter
from huggingface_hub import snapshot_download
from tokenizers import AddedToken, Regex, Tokenizer, decoders, models, normalizers, pre_tokenizers


LANGUAGES = {
    "Chinese": "zh", "English": "en", "Cantonese": "yue", "Arabic": "ar",
    "German": "de", "French": "fr", "Spanish": "es", "Portuguese": "pt",
    "Indonesian": "id", "Italian": "it", "Korean": "ko", "Russian": "ru",
    "Thai": "th", "Vietnamese": "vi", "Japanese": "ja", "Turkish": "tr",
    "Hindi": "hi", "Malay": "ms", "Dutch": "nl", "Swedish": "sv",
    "Danish": "da", "Finnish": "fi", "Polish": "pl", "Czech": "cs",
    "Filipino": "fil", "Persian": "fa", "Greek": "el", "Romanian": "ro",
    "Hungarian": "hu", "Macedonian": "mk",
}


def save_tokenizer(directory: Path, target: Path) -> None:
    # Match qwen3-asr's hub tokenizer builder, including the split before byte encoding.
    tokenizer = Tokenizer(models.BPE.from_file(str(directory / "vocab.json"), str(directory / "merges.txt")))
    tokenizer.normalizer = normalizers.NFC()
    split = Regex(r"(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n\p{L}\p{N}]?\p{L}+|\p{N}| ?[^\s\p{L}\p{N}]+[\r\n]*|\s*[\r\n]+|\s+(?!\S)|\s+")
    tokenizer.pre_tokenizer = pre_tokenizers.Sequence([
        pre_tokenizers.Split(split, behavior="isolated"),
        pre_tokenizers.ByteLevel(add_prefix_space=False, use_regex=False),
    ])
    tokenizer.decoder = decoders.ByteLevel()
    added_tokens = json.loads((directory / "tokenizer_config.json").read_text())["added_tokens_decoder"]
    for token_id, config in sorted(added_tokens.items(), key=lambda entry: int(entry[0])):
        token = AddedToken(**config)
        if config["special"]:
            tokenizer.add_special_tokens([token])
        else:
            tokenizer.add_tokens([token])
        if tokenizer.token_to_id(config["content"]) != int(token_id):
            raise ValueError(f"Token {token} was assigned a different ID than {token_id}")
    tokenizer.save(str(target))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--models-dir", type=Path, required=True, help="Vibe's configured models folder")
    parser.add_argument("--repo", default="Qwen/Qwen3-ASR-1.7B")
    args = parser.parse_args()
    models_dir = args.models_dir.expanduser()
    name = args.repo.rsplit("/", 1)[-1].lower()
    directory = models_dir / name
    snapshot_download(
        args.repo, local_dir=directory,
        allow_patterns=["*.safetensors", "*.json", "merges.txt"],
    )
    config = json.loads((directory / "config.json").read_text())
    if config.get("model_type") != "qwen3_asr":
        raise ValueError(f"Expected a Qwen3-ASR checkpoint in {directory}")
    index = directory / "model.safetensors.index.json"
    shards = set(json.loads(index.read_text())["weight_map"].values()) if index.is_file() else {"model.safetensors"}
    if not shards or any(not (directory / shard).is_file() for shard in shards):
        raise ValueError(f"Incomplete safetensors checkpoint in {directory}")
    languages = [LANGUAGES[language] for language in config["support_languages"]]
    with TemporaryDirectory(dir=directory) as tmp:
        tokenizer = Path(tmp) / "tokenizer.json"
        save_tokenizer(directory, tokenizer)
        tokenizer.replace(directory / "tokenizer.json")
    pointer = models_dir / f"{name}.gguf"
    with TemporaryDirectory(dir=models_dir) as tmp:
        pending = Path(tmp) / pointer.name
        writer = GGUFWriter(pending, "qwen3_asr")
        writer.add_string("qwen3_asr.model_dir", name)
        writer.add_array("general.languages", languages)
        writer.write_header_to_file()
        writer.write_kv_data_to_file()
        writer.write_tensors_to_file()
        writer.close()
        # The desktop model scanner rejects files smaller than 256 KiB.
        with pending.open("ab") as file:
            file.truncate(max(file.tell(), 256 * 1024))
        pending.replace(pointer)
    print(pointer)


if __name__ == "__main__":
    main()
