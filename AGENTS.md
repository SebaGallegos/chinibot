# AGENTS.md — Discord Music Bot

## Primer paso
- Antes de cualquier cambio, leer `README.md` y evaluar el impacto desde el punto de vista del usuario final (instalación, configuración, comandos y comportamiento visible). Actualizarlo si el cambio lo afecta.

## Stack
Rust + poise/serenity/songbird/symphonia/tokio; audio en streaming (`yt-dlp` + `ffmpeg`), sin archivos temporales.
Dev: Windows 11. Prod: OCI Ubuntu 22.04 `VM.Standard.E2.1.Micro` (1 GB + 2 GB swap); deploy solo en CI.

## Comandos
`cargo fmt --check`
`cargo check`
`cargo clippy -- -D warnings`
`cargo test`
`cargo run` — requiere `DISCORD_TOKEN` en `.env` y `ffmpeg`/`yt-dlp` en `PATH`.
`cargo build --release` — **solo CI** (`ubuntu-22.04`); nunca en OCI.

## Convenciones
- Commits: Conventional Commits en inglés.
- PR: título en inglés (Conventional Commit), descripción en español.
- El agente no crea commits automáticos: indica archivos a staging y mensaje sugerido.
- `main` protegida; trabajar en `feature/*` desde `dev`, PR a `dev`; promover a `main` solo desde `dev`.
- `dotenvy::dotenv().ok()` al inicio de `main()`; en prod, systemd inyecta `EnvironmentFile`.
- Sin rutas hardcodeadas: resolver `ffmpeg`/`yt-dlp` por `PATH`. Preferir `rustls` sobre OpenSSL nativo.

## Límites críticos
- RAM prod: `MemoryMax=450M`; reposo <40 MB. `/stop` e inactividad (3 min) liberan voz, cola e hijos `ffmpeg`/`yt-dlp`.
- Nunca compilar en OCI: 1 GB RAM. Release solo en GitHub Actions.
- El agente no ejecuta SSH/comandos remotos: deja los comandos en el chat para el usuario.
- No commitear `.env`, tokens ni cookies; usar `.env.example` como plantilla.
- WARP: solo modo proxy local (`127.0.0.1`); nunca túnel global ni `http_proxy`/`https_proxy` globales.
- `YTDLP_PROXY` afecta solo al client de streams de Songbird; dejarlo vacío en local.

## Referencias
- Infraestructura: `docs/infrastructure.md`
- Roadmap: `docs/plan.md`
- Hallazgos de producción: `docs/runtime-notes.md`
- Procedimiento WARP: `.opencode/skills/yt-dlp-warp-proxy/SKILL.md`
