# Notas de Producción: yt-dlp, WARP y latencia

## Implementado
- Fases 1-5 del roadmap completadas y desplegadas.
- Songbird 0.6 resuelve el error de voz `4017 E2EE/DAVE protocol required`.
- Comandos de música, cola en memoria y desconexión por inactividad (3 min).
- CI/CD con GitHub Actions: build en `ubuntu-22.04` y deploy por SSH/SCP a OCI.
- Runtime de OCI: `yt-dlp` standalone, `deno`, `bgutil-pot` y plugin de PO token.
- Cloudflare WARP en modo proxy local para la salida de `yt-dlp`.
- `YTDLP_PROXY` opcional para que el client HTTP de Songbird descargue el stream por el mismo proxy.
- `/play` hace una sola extracción de `yt-dlp` y reutiliza URL/headers para crear el stream; se registra `elapsed_ms`.
- `/playlist` lista con `--flat-playlist` y resuelve cada pista a T-30 s del final (ticker de 5 s); nunca resuelve N streams de golpe.
- La cola de playlists vive en `src/playlist.rs`; Songbird solo ejecuta la pista actual y la siguiente ya resuelta.
- `PLAYLIST_MAX_TRACKS` (50) y `PREFETCH_LEAD_SECS` (30) permiten ajustar tope y antelación sin recompilar.
- Todas las invocaciones de `yt-dlp` (comandos y prefetch) pasan por un semáforo global de 2 permisos en `src/ytdlp.rs`.
- `/play` ignora `list=` y reproduce solo el video; `/playlist` es el único que expande listas.

## Hallazgos
1. La IP de datacenter de OCI dispara el bot-check de YouTube: `LOGIN_REQUIRED` y `Sign in to confirm you’re not a bot`.
2. El PO provider era detectado (`[pot] PO Token Providers: ...`) pero no generaba tokens: el bloqueo ocurría antes de necesitarlos.
3. Con WARP, `yt-dlp` ya obtenía el título, pero el audio fallaba con `403 Forbidden`. Causa: Songbird descarga el stream con su propio `reqwest::Client`, no con `yt-dlp` ni `ffmpeg`.
4. `YTDLP_PROXY=socks5h://127.0.0.1:40000` corrigió el `403`. En local, sin la variable, el comportamiento no cambia.
5. Antes, `/play` ejecutaba `yt-dlp` **dos veces**: `aux_metadata()` para el mensaje y `create_async()` al preparar el track. Ahora se hace un solo `query(1)` y se reutiliza el resultado.
6. La demora restante venía del JS challenge con `deno` (9,7 s de 20 s) que dispara `tv_samsung`, el primer cliente del default set de `yt-dlp`. WARP y `bgutil-pot` no eran el cuello de botella (`warp=on`, 158-902 ms por request).
7. `visionos` es un cliente JSLESS: no usa `deno` ni PO token y entrega audio opus (~135 kbps, formato 251, `https`). Con `player_client=visionos` la extracción bajó a ~6-7 s.
8. Con `yt-dlp` 2026.11.23, `visionos` devuelve solo formatos m3u8 (formato 234) y el selector `ba[abr>0][vcodec=none]` de Songbird falla con `Requested format is not available`. El selector propio usa `ba[abr>0][vcodec=none]/ba/best` y cae a `ba` (m3u8 nativo, manejado por `HlsRequest`).
9. Las IPs de salida de WARP pueden degradarse/bloquearse con el tiempo: se observó `LOGIN_REQUIRED` tanto con `visionos` como con fallback default. Tras reiniciar `warp-svc` + `warp-proxy`, WARP obtuvo otra salida (`warp=on`) y `visionos` volvió a extraer correctamente. La rotación de IP no está garantizada.

## Contras
- WARP no es un proxy residencial: no permite elegir país, puede cambiar de IP y su uso masivo es sensible a ToS.
- WARP añade un salto de red y es un punto único de fallo; si se cae, `yt-dlp` y el stream fallan.
- El PO token no arregla por sí solo la reputación de una IP de datacenter.
- Cloudflare Workers/R2/Tunnel no resuelven el bloqueo: Workers no puede ejecutar `yt-dlp`, R2 es almacenamiento y Tunnel no cambia la IP de salida.
- Browser Rendering tiene un free tier muy limitado (~10 min/día) y no es viable para extracción continua.
- La doble extracción de `yt-dlp` duplica latencia y carga de CPU en una VM de 1 GB.

## Soluciones aplicadas
- Binario standalone de `yt-dlp` para evitar Python 3.10 unsupported.
- `deno` como JS runtime para evitar `No supported JavaScript runtime could be found`.
- `bgutil-pot` + plugin para PO tokens, con servicio systemd local.
- WARP en modo proxy local (`warp-cli mode proxy`, puerto `40000`) en vez de túnel global, para no cortar SSH ni proxyar Discord.
- `--proxy socks5h://127.0.0.1:40000` en `/etc/yt-dlp.conf`.
- `build_http_client()` en `src/main.rs` + `YTDLP_PROXY` en el override de systemd.
- Documentación y procedimiento operativo en `.opencode/skills/yt-dlp-warp-proxy/SKILL.md`.
- Refactor de `/play` para una sola extracción de `yt-dlp` y construcción directa de `HttpRequest`/`HlsRequest`.
- `player_client=visionos` en `/etc/yt-dlp.conf` para evitar el JS challenge de `tv_samsung`.
- Fallback en `src/commands/music.rs`: si `visionos` falla, reintenta con `player_client=default,-visionos`.
- Selector de audio con fallback a `ba` para aceptar los m3u8 de `visionos`; `build_stream_input` ya elige `HlsRequest` cuando `protocol == "m3u8_native"`.
- Scripts operativos en repo: `scripts/oci-healthcheck.sh`, `scripts/oci-diagnostics.sh`, `scripts/oci-warp-remediate.sh` (ver `docs/oci-pending-plan.md`).

## Próximo
- Probar `/playlist` en producción: hueco entre pistas, skip en el umbral, pausa >30 s y pista no disponible.
- Promover `dev` → `main` con el fix de WARP, la documentación y la extracción única (el fix aún no está en `main`).
- Validar en producción que la latencia de `/play` bajó con la extracción única.
- Validar `visionos` con videos "made for kids" o con edad restringida (el fallback los cubre, pero es más lento).
- Evaluar cachear la URL resuelta por video (~1 h) para repeticiones.
- Endurecer/limpiar `warp-proxy.service` (drop-in/duplicados) y validar reconexión tras reboot.
- Definir estrategia de remediación cuando WARP quede bloqueado por bot-check (restart best-effort + cooldown; IP nueva no garantizada).
- Actualizar `bgutil-pot` (server + plugin compatibles, misma versión) y verificar detección.
- Medir tiempo de extracción con `time sudo -u discordbot yt-dlp -j ...` antes y después de cada optimización.
