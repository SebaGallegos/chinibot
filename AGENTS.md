# AGENTS.md — Discord Music Bot (Rust)

## Stack
- Bot de música para Discord en Rust: `poise`, `serenity`, `songbird`, `symphonia`, `tokio`; audio por streaming con `yt-dlp` + `ffmpeg` (sin archivos temporales).
- Dev: Windows 11 (x86_64). Prod: Oracle Cloud `VM.Standard.E2.1.Micro` (1 GB RAM + 2 GB swap), Ubuntu 22.04; deploy por GitHub Actions vía SSH/SCP.

## Comandos
- `cargo check` — verificación rápida.
- `cargo clippy -- -D warnings` — lint.
- `cargo test` — tests.
- `cargo run` — ejecución local (requiere `DISCORD_TOKEN` en `.env` y `ffmpeg`/`yt-dlp` en `PATH`).
- `cargo fmt --check` — formato.
- `cargo build --release` — **solo CI** (`ubuntu-22.04`, `glibc` compatible); **nunca en OCI**.

## Convenciones
- **Commits:** Conventional Commits en inglés (ej.: `feat: add play command`, `fix: handle empty queue on skip`, `chore: update CI workflow`).
- **Commits automáticos:** salvo indicación contraria, el agente no crea commits automáticamente; en su lugar indica al usuario los archivos a añadir al staging y el nombre del commit sugerido.
- **Ramas:** `main` protegida. Features/cambios profundos en `feature/nombre-feature` desde `dev`, PR hacia `dev`. Promover a `main` solo desde `dev` por el flujo acordado.
- **Config:** `dotenvy::dotenv().ok()` al inicio de `main()`; en prod, `systemd` inyecta `EnvironmentFile`.
- **Portabilidad:** sin rutas hardcodeadas; resolver `ffmpeg`/`yt-dlp` por `PATH`. Preferir `rustls` sobre `openssl` nativo.
- **Audio:** streaming directo `songbird` + `yt-dlp` + `ffmpeg`; no buffers completos en RAM ni descargas a disco. Limitar cola/cachés.

## Límites críticos
- **RAM prod:** `MemoryMax=450M`; en reposo `< 40 MB`. Liberar recursos al `/stop` o inactividad (desconectar voz, limpiar cola, terminar hijos `ffmpeg`/`yt-dlp`).
- **Sin build en servidor:** OCI tiene 1 GB RAM; compilar release solo en GitHub Actions.
- **SSH/remoto:** autenticación por SSH. El agente no ejecuta comandos remotos; deja los comandos en el chat para que el usuario los ejecute manualmente.
- **Secretos:** no commitear `.env` ni tokens; usar `.env.example` como plantilla.

## Referencias
- Infraestructura y despliegue: `docs/infrastructure.md`
- Roadmap de implementación: `docs/plan.md`
