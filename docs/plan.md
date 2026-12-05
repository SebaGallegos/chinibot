# Roadmap de Implementación

Estado: fases 1-5 completadas; fases 6 y 7 en curso.

## Fase 1: Inicialización del Proyecto en Windows (Local) ✅
- [x] Proyecto Cargo `discord-music-bot` con `Cargo.toml` y perfil release (`lto = "thin"`, `codegen-units = 1`, `strip = true`).
- [x] `.gitignore` (`/target`, `.env`) y `.env.example` (`DISCORD_TOKEN`, `RUST_LOG`, `YTDLP_PROXY`).
- [x] `ffmpeg` y `yt-dlp` verificados en el `PATH` de Windows.

## Fase 2: Implementación del Core del Bot (`src/`) ✅
- [x] `src/main.rs`: `tracing`, `.env`, intents `GUILDS`/`GUILD_VOICE_STATES`, `songbird` y apagado limpio.
- [x] Comandos `/play`, `/skip`, `/stop`, `/pause`, `/resume` y `/queue`.
- [x] `Track::new_with_data` + `TrackMeta` para título/duración.
- [x] Desconexión automática por inactividad (3 min) para liberar RAM.

## Fase 3: Pruebas Locales en Windows ✅
- [x] `cargo fmt --check`, `cargo check`, `cargo clippy -- -D warnings`.
- [x] Pruebas manuales en Discord: unión a voz, URL, búsqueda, cola y `/stop`.

## Fase 4: Pipeline CI/CD con GitHub Actions ✅
- [x] `.github/workflows/deploy.yml`: trigger `push` a `main` + `workflow_dispatch`, concurrency `deploy-production`.
- [x] Runner `ubuntu-22.04`, cache, `cargo build --release`, SCP y restart atómico.
- [x] Secretos `OCI_HOST`, `OCI_USER`, `OCI_SSH_KEY` configurados.

## Fase 5: Puesta en Producción ✅
- [x] Deploy verificado desde GitHub Actions.
- [x] Servicio `discord-bot` activo/enabled con `EnvironmentFile` y `MemoryMax=450M`.
- [x] Runtime OCI saneado: `yt-dlp` standalone, `deno`, `bgutil-pot` y plugin de PO token.

## Fase 6: Ajustes post-producción (en curso)
- [x] Cloudflare WARP en modo proxy local (puerto `40000`) para salida de `yt-dlp`.
- [x] `YTDLP_PROXY` opcional para el client de streams de Songbird (commit `9455f19`, PR #4).
- [x] Documentación actualizada: `docs/runtime-notes.md` y skill `.opencode/skills/yt-dlp-warp-proxy/`.
- [ ] Promover `dev` → `main` con WARP, documentación y extracción única (`main` en `01ba45d`, `dev` en `c5ea785` + fix pendiente de commit).
- [x] Eliminar la doble ejecución de `yt-dlp` por `/play`; ahora se hace un solo `query(1)` y se reutilizan URL/headers (`src/commands/music.rs`).
- [x] Registrar `elapsed_ms` de la extracción de metadatos en los logs.
- [x] Fijar `youtube:player_client=visionos` en `/etc/yt-dlp.conf`: sin JS challenge ni PO token, extracción de ~6-7 s (antes ~16-18 s). Fallback a clientes default en el código.
- [ ] Endurecer/limpiar `warp-proxy.service` y validar reconexión WARP tras reboot (hay drop-in/duplicados pendientes de revisar).
- [ ] Definir remediación ante bot-check por egress WARP (scripts `oci-healthcheck/diagnostics/warp-remediate` creados en repo; falta validar en OCI y decidir timer).
- [ ] Actualizar `bgutil-pot` (server + plugin, misma versión) y verificar compatibilidad.
- [ ] Medir latencia antes/después de las optimizaciones.

## Fase 7: Playlists con prefetch (implementado, pendiente prueba manual)
- [x] Extracción propia en `src/ytdlp.rs`: `resolve` con timeout/kill-on-drop y fallback de `player_client`; `flat_playlist` con `--flat-playlist --yes-playlist --playlist-end`.
- [x] Comando `/playlist` con tope configurable (`PLAYLIST_MAX_TRACKS`, 50 por defecto, 100 duro).
- [x] Cola propia por guild (`src/playlist.rs`); Songbird solo mantiene la pista actual y la siguiente.
- [x] Prefetch a T-30 s (`PREFETCH_LEAD_SECS`) con ticker de 5 s que también evalúa inactividad; extracciones `yt-dlp` limitadas a 2 en paralelo (semáforo en `src/ytdlp.rs`).
- [x] `/play` sigue reproduciendo un solo video aunque la URL incluya `list=`; solo `/playlist` expande listas.
- [x] Fallos consecutivos (máx. 3) omiten pistas y avisan al canal; `/stop` e inactividad invalidan prefetches en vuelo.
- [x] `/queue` muestra pistas resueltas y pendientes.
- [ ] Prueba manual en Discord: skip cerca del final, pausa >30 s, playlist con pista bloqueada y dos guilds a la vez.
