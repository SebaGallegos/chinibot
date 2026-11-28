# Infraestructura y Despliegue

Estado actual de la infraestructura (extraído del antiguo `PLAN.md`).

## Servidor (Oracle Cloud — Ubuntu 22.04)
- VM: `VM.Standard.E2.1.Micro` (1/8 OCPU AMD, 1 GB RAM física + 2 GB Swap).
- **Swap:** `/swapfile` de 2 GB, `vm.swappiness=10`, persistente en `/etc/fstab`.
- **Dependencias de audio:**
  - `ffmpeg` instalado vía `apt`.
  - `yt-dlp` instalado desde GitHub Releases en `/usr/local/bin/yt-dlp` (ejecutable), con cron semanal: `0 4 * * 1 /usr/local/bin/yt-dlp -U`.
- **Usuario y directorios:**
  - Usuario de sistema sin login: `discordbot`.
  - Ruta de despliegue: `/opt/discordbot/app/` (permisos `775`, grupo `discordbot`, `ubuntu` pertenece a `discordbot`).
  - Archivo de entorno: `/opt/discordbot/app/.env` (`chmod 600`, dueño `discordbot:discordbot`) con `DISCORD_TOKEN` y `RUST_LOG=info`.
- **Servicio systemd (`discord-bot.service`):**
  - Archivo: `/etc/systemd/system/discord-bot.service`.
  - Ejecuta `/opt/discordbot/app/bot` como `discordbot`, con `EnvironmentFile=/opt/discordbot/app/.env`.
  - Límites: `MemoryMax=450M`, `Restart=always`, `RestartSec=5`.
  - Nota: aún no habilitado/iniciado; esperar primer despliegue del binario.
- **Permisos CI/CD:**
  - `/etc/sudoers.d/discordbot`: permite a `ubuntu` ejecutar `sudo /usr/bin/systemctl restart discord-bot` sin contraseña.

## CI/CD (GitHub Actions)
- Workflow previsto: `.github/workflows/deploy.yml` en `ubuntu-22.04`.
- Trigger: alinear con el flujo de ramas acordado (`main` protegida, trabajo vía `dev` / `feature/*`).
- Pasos previstos: cache `Swatinem/rust-cache@v2`, `cargo build --release`, SCP del binario a `/opt/discordbot/app/bot.new`, intercambio atómico y `sudo systemctl restart discord-bot`.
- Secretos requeridos: `OCI_HOST`, `OCI_USER`, `OCI_SSH_KEY`.

## Puesta en producción (primera vez)
- Editar `/opt/discordbot/app/.env` con el token real de Discord.
- Ejecutar: `sudo systemctl enable --now discord-bot`.
- Auditar: `systemctl status discord-bot` y `free -h`.
