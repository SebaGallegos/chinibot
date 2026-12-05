# Infraestructura y Despliegue

Estado actual de la infraestructura en producción. Procedimientos operativos: `docs/runtime-notes.md` y `.opencode/skills/yt-dlp-warp-proxy/SKILL.md`.

## Servidor (Oracle Cloud — Ubuntu 22.04)
- VM: `VM.Standard.E2.1.Micro` (1/8 OCPU AMD, 1 GB RAM física + 2 GB swap).
- Swap: `/swapfile` de 2 GB, `vm.swappiness=10`, persistente en `/etc/fstab`.
- Usuario de sistema sin login: `discordbot`.
- Despliegue: `/opt/discordbot/app/` (grupo `discordbot`, `ubuntu` pertenece al grupo).
- Entorno: `/opt/discordbot/app/.env` (`chmod 600`) con `DISCORD_TOKEN` y `RUST_LOG=info`.

### Audio y anti-bot
- `ffmpeg` instalado vía `apt`.
- `yt-dlp` standalone en `/usr/local/bin/yt-dlp` (evita Python 3.10; no actualizar con pip ni actualizar Python del sistema); cron semanal `0 4 * * 1 /usr/local/bin/yt-dlp -U`.
- `deno` en `/usr/local/bin/deno` como JS runtime.
- `bgutil-pot`: servicio `bgutil-pot` en `127.0.0.1:4416`; plugin en `/opt/discordbot/yt-dlp-plugins/`. Mantener server y plugin en la misma versión compatible.
- Cloudflare WARP en modo proxy local, puerto `40000`, verificado con `warp=on`. Nunca en modo túnel global.
- `/etc/yt-dlp.conf`:

```text
--plugin-dirs /opt/discordbot/yt-dlp-plugins
--js-runtimes deno:/usr/local/bin/deno
--proxy socks5h://127.0.0.1:40000
--extractor-args "youtube:player_client=visionos"
```

### Servicio systemd
- Unidad: `/etc/systemd/system/discord-bot.service`, activa y habilitada.
- Ejecuta `/opt/discordbot/app/bot` como `discordbot` con `EnvironmentFile=/opt/discordbot/app/.env`.
- Límites: `MemoryMax=450M`, `Restart=always`, `RestartSec=5`.
- Override (`systemctl edit discord-bot`): `Environment=YTDLP_PROXY=socks5h://127.0.0.1:40000`.
- `/etc/sudoers.d/discordbot`: permite a `ubuntu` ejecutar `sudo /usr/bin/systemctl restart discord-bot` sin contraseña.
- WARP proxy: `warp-proxy.service` existe en OCI para mantener WARP en modo proxy local; pendiente endurecer/limpiar drop-in y validar tras reboot (ver `docs/oci-pending-plan.md`).

### Scripts operativos (repo)
- `scripts/oci-healthcheck.sh`: healthcheck read-only (servicios, `warp=on`, env/proxy). Destino sugerido en OCI: `/opt/discordbot/bin/oci-healthcheck.sh`.
- `scripts/oci-diagnostics.sh`: diagnóstico completo (incluye pruebas de extracción yt-dlp visionos/default/config real). Útil en `/tmp` o en `/opt/discordbot/bin/`.
- `scripts/oci-warp-remediate.sh`: remediación best-effort de WARP (reconecta/reinicia stack, cooldown/lock, opcional probe yt-dlp). No garantiza IP nueva.

## CI/CD (GitHub Actions)
- Workflow real: `.github/workflows/deploy.yml`.
- Trigger: `push` a `main` y `workflow_dispatch`; concurrencia `deploy-production` sin cancelar en progreso.
- Runner `ubuntu-22.04`, `Swatinem/rust-cache@v2`, `cargo build --release`.
- SCP a `/opt/discordbot/app`, intercambio atómico a `/opt/discordbot/app/bot` y `systemctl restart discord-bot`.
- Secretos requeridos: `OCI_HOST`, `OCI_USER`, `OCI_SSH_KEY`.

## Verificación rápida
`systemctl status discord-bot`
`sudo journalctl -u discord-bot -n 100 --no-pager`
`sudo warp-cli status`
`curl -x socks5h://127.0.0.1:40000 https://cloudflare.com/cdn-cgi/trace | grep "^warp="`
`sudo systemctl show discord-bot -p Environment | tr " " "\n" | grep YTDLP_PROXY`
