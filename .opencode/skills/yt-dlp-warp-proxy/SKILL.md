---
name: yt-dlp-warp-proxy
description: Configurar o verificar Cloudflare WARP en modo proxy local y enrutar yt-dlp y los streams de Songbird por él en OCI.
---

# yt-dlp + WARP proxy

Usar cuando YouTube bloquea la IP de OCI con `Sign in to confirm you’re not a bot`, `LOGIN_REQUIRED` o `403 Forbidden` en el stream de audio.

## 1. Modo proxy (nunca túnel global)
```bash
sudo systemctl enable --now warp-svc
sudo warp-cli --accept-tos mode proxy
sudo warp-cli --accept-tos proxy port 40000
sudo warp-cli --accept-tos connect
sudo warp-cli status
```
En versiones antiguas el comando puede ser `warp-cli set-mode proxy`.

Verificación:
```bash
curl -x socks5h://127.0.0.1:40000 https://cloudflare.com/cdn-cgi/trace | grep "^warp="
```
Debe devolver `warp=on`.

## 2. Config global de yt-dlp
`/etc/yt-dlp.conf` debe contener:
```text
--plugin-dirs /opt/discordbot/yt-dlp-plugins
--js-runtimes deno:/usr/local/bin/deno
--proxy socks5h://127.0.0.1:40000
```

## 3. Bot: variable de entorno
```bash
sudo systemctl edit discord-bot
```
```ini
[Service]
Environment=YTDLP_PROXY=socks5h://127.0.0.1:40000
```
```bash
sudo systemctl daemon-reload
sudo systemctl restart discord-bot
```

## 4. Verificación end-to-end
```bash
sudo systemctl show discord-bot -p Environment | tr " " "\n" | grep YTDLP_PROXY
PID=$(systemctl show -p MainPID --value discord-bot)
sudo tr "\0" "\n" < /proc/$PID/environ | grep YTDLP_PROXY
sudo journalctl -u discord-bot -f -n 100
```
Probar `/play`: no debe aparecer `403 Forbidden` ni `Errored(Create(Fail(...)))`.

## 5. Troubleshooting
- `warp=off`: repetir `connect` y revisar egress UDP 443 en OCI.
- `403 Forbidden` en el stream: revisar `YTDLP_PROXY` en el proceso; el título saliendo bien no implica que el stream esté proxyado.
- Mucha latencia: `/play` ejecuta `yt-dlp` dos veces; ver `docs/runtime-notes.md`.
- No definir `http_proxy`/`https_proxy` globales: se proxyaría también el gateway de Discord.
- El proxy queda solo en `127.0.0.1`; no exponerlo públicamente.
