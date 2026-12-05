# Plan pendiente: WARP, healthcheck y remediación (OCI)

Fecha: 2026-12-04  
Estado: pendiente de validar en OCI / integrar al repo según corresponda.

Resumen de lo pendiente tras la sesión de diagnóstico de WARP/yt-dlp. Complementa `docs/plan.md`.

## Contexto

- WARP en **modo proxy local** (`socks5h://127.0.0.1:40000`), nunca túnel global.
- `/etc/yt-dlp.conf`: proxy + `youtube:player_client=visionos`.
- Bot usa `YTDLP_PROXY` para streams de Songbird.
- Hubo `LOGIN_REQUIRED / Sign in to confirm you're not a bot` con visionos y fallback cuando la salida WARP estaba bloqueada.
- Tras reiniciar `warp-svc` + `warp-proxy`, salió otra IP (`warp=on`, GRU/BR) y visionos volvió a extraer OK.
- Scripts en repo: `scripts/oci-diagnostics.sh`, `scripts/oci-warp-remediate.sh`, `scripts/oci-healthcheck.sh`.
- Log de diagnóstico local (no commitear): `results/oci-diagnostics.log`.

## Pendiente

### 1) Endurecer/limpiar `warp-proxy.service` en OCI
- [ ] Inspeccionar unidad real y drop-in: `sudo systemctl cat warp-proxy.service`.
- [ ] Eliminar ExecStart duplicados / override conflictivo.
- [ ] Endurecer: `After/Wants=network-online.target`, `Requires=warp-svc.service`, `RemainAfterExit=yes`, `Restart=on-failure`, `RestartSec=20`, límites de arranque, verificación final `warp=on`.
- [ ] `daemon-reload`, restart, validar tras reboot real.
- [ ] Documentar en `docs/infrastructure.md` y `.opencode/skills/yt-dlp-warp-proxy/SKILL.md`.

### 2) Healthcheck en OCI
- [ ] Instalar `scripts/oci-healthcheck.sh` en `/opt/discordbot/bin/oci-healthcheck.sh`.
- [ ] Ejecutar y ajustar severidades si hace falta.
- [ ] Opcional futuro: timer systemd solo diagnóstico (sin auto-remediación inicial).

### 3) Remediación automática WARP
- [ ] Revisar/instalar `scripts/oci-warp-remediate.sh` en `/opt/discordbot/bin/`.
- [ ] Probar manual y con `--probe-ytdlp`; confirmar cooldown/lock.
- [ ] Validar que solo rota ante bot-check/`LOGIN_REQUIRED`.
- [ ] Si es seguro, evaluar timer systemd (10 min, cooldown 15 min). IP nueva no garantizada.

### 4) Actualizar bgutil-pot
- [ ] Versión actual observada: 0.8.1; última release consultada: 2.0.2.
- [ ] Revisar release notes/assets del artefacto RS usado; actualizar server + plugin juntos.
- [ ] Reiniciar `bgutil-pot`, verificar detección en `yt-dlp -v`, re-ejecutar diagnóstico.

### 5) yt-dlp / bloqueos YouTube
- [ ] Confirmar versión instalada y última release.
- [ ] Actualizar solo standalone: `sudo /usr/local/bin/yt-dlp -U`. **No pip, no actualizar Python del sistema**.
- [ ] Verificar cron semanal existente.
- [ ] Ante `LOGIN_REQUIRED`: correr `oci-diagnostics.sh`, revisar `warp=on`, rotar WARP, evaluar cliente/fallback. Evitar cookies como primera opción.

### 6) Repo / higiene
- [ ] Decidir si `results/` se ignora en git; no commitear logs sensibles.
- [ ] Versionar scripts útiles; considerar `infra/systemd/` para plantillas de unidades/timers.
- [ ] Actualizar `docs/infrastructure.md`, `docs/runtime-notes.md`, `docs/plan.md` al cerrar.

## Comandos rápidos

```bash
sudo systemctl status warp-svc warp-proxy bgutil-pot discord-bot --no-pager
curl -fsS --max-time 10 -x socks5h://127.0.0.1:40000 https://cloudflare.com/cdn-cgi/trace | grep -E '^(warp|ip|loc|colo)='
sudo -u discordbot /usr/local/bin/yt-dlp --ignore-config --no-playlist -f 'ba[abr>0][vcodec=none]/ba/best' --proxy socks5h://127.0.0.1:40000 --extractor-args 'youtube:player_client=visionos' --get-title --get-id 'https://www.youtube.com/watch?v=jNQXAC9IVRw'
sudo bash /tmp/oci-diagnostics.sh 2>&1 | tee /tmp/oci-diagnostics.log
```
