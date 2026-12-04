# Remote Qwen3-ASR on NVIDIA

Run these commands on a Linux x86-64 host from the repository's `server/docker` directory. Install Docker Engine, Compose and NVIDIA Container Toolkit. Check the driver and the GPU available to Docker.

```sh
nvidia-smi --query-gpu=name,compute_cap --format=csv
docker run --rm --gpus all nvidia/cuda:12.4.1-runtime-ubuntu22.04 nvidia-smi -L
```

Create the deployment configuration once. On a Tailscale host, bind port 8080 to its Tailscale IP. For a LAN deployment set VIBE_BIND_IP to the LAN interface address. Set CUDA_COMPUTE_CAP to your GPU's compute capability without the decimal point (86 for an RTX 3060).

```sh
umask 077
cp .env.example .env
sed -i "s/^VIBE_SERVER_API_KEY=$/VIBE_SERVER_API_KEY=$(openssl rand -hex 32)/" .env
echo "VIBE_BIND_IP=$(tailscale ip -4)" >> .env
docker compose build
```

Prepare the Qwen checkpoint and its GGUF pointer in the same models directory. The helper download commands run under your host UID so they can write to the bind mount. Allow the runtime user to read the files.

```sh
mkdir -p models
uv run ../crates/vibe-server/scripts/qwen3_asr_prepare.py --models-dir ./models
docker compose run --rm --user "$(id -u):$(id -g)" vibe-server pull \
  https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin \
  --output /models/ggml-silero-v6.2.0.bin
echo "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987  models/ggml-silero-v6.2.0.bin" | sha256sum -c
```

For speaker labels, install the diarization model. To omit it, set `VIBE_SERVER_DIARIZE_MODEL=` in .env. The URLs and checksums come from the repository's website/public/models.json.

```sh
docker compose run --rm --user "$(id -u):$(id -g)" vibe-server pull \
  https://huggingface.co/vibe-app/nemotron-3-diarization-gguf/resolve/main/nemotron-3-diarization-Q8_0.gguf \
  --output /models/nemotron-3-diarization-Q8_0.gguf
echo "a25f026847d765c8661fd5095c73a0e5f20d310dcb8249c654e3828592a2fc73  models/nemotron-3-diarization-Q8_0.gguf" | sha256sum -c
```

Start the service and test it on the bound address. Qwen uses Candle CUDA. The helper models can run on CPU.

```sh
chmod -R a+rX models
docker compose up -d --build
. ./.env
endpoint="http://${VIBE_BIND_IP:-127.0.0.1}:8080"
curl -fsS "$endpoint/health"
curl -s -o /dev/null -w '%{http_code}\n' "$endpoint/v1/models"  # 401
curl -fsS -H "Authorization: Bearer $VIBE_SERVER_API_KEY" "$endpoint/v1/models"
curl -fsS -H "Authorization: Bearer $VIBE_SERVER_API_KEY" \
  -F file=@zh.wav -F language=zh -F response_format=verbose_json -F diarize=true \
  "$endpoint/v1/audio/transcriptions"
docker compose logs --tail=50
```

In Vibe desktop, open **Settings → Remote server**, enter the endpoint and API key, test the connection and enable remote transcription. Vibe uploads the selected audio or video and streams the transcription back. Local model settings take effect again when remote mode is switched off. The key is saved in the desktop app_config.json.

The server releases the startup model after five idle minutes. The next transcription reloads it automatically. Set `VIBE_SERVER_UNLOAD_TIMEOUT` in `.env` to a duration such as `15m`, or `0` to keep the model resident, then run `docker compose up -d`.
