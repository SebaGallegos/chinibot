# Roadmap de Implementación

## Fase 1: Inicialización del Proyecto en Windows (Local)
- [ ] Inicializar proyecto Cargo (`cargo init --name discord-music-bot`).
- [ ] Configurar `Cargo.toml` con dependencias (`poise`, `serenity`, `songbird`, `tokio`, `dotenvy`, `tracing`, `tracing-subscriber`, `reqwest` con `rustls-tls`) y perfil `[profile.release]` optimizado (`lto = "thin"`, `codegen-units = 1`, `strip = true`).
- [ ] Crear `.gitignore` (`/target`, `.env`) y `.env.example` (`DISCORD_TOKEN=`, `RUST_LOG=info`).
- [ ] Verificar que `ffmpeg` y `yt-dlp` estén disponibles en el `PATH` de Windows para pruebas locales.

## Fase 2: Implementación del Core del Bot (`src/`)
- [ ] Estructurar módulos limpios:
  - `src/main.rs`: Inicialización de `tracing`, carga de `.env`, configuración de intents (`GUILDS`, `GUILD_VOICE_STATES`), registro de `songbird` en el cliente de `serenity` y manejo de apagado limpio (`Ctrl+C` / `SIGTERM`).
  - `src/commands/mod.rs` y comandos de voz:
    - `/play <query_o_url>`: Conectar al canal de voz del usuario, resolver búsqueda o URL vía `songbird::input::YoutubeDl`, encolar pista y mostrar feedback con metadatos (título, duración, thumbnail).
    - `/skip`: Saltar la canción actual.
    - `/stop`: Detener reproducción, vaciar cola y desconectar del canal de voz (liberando RAM de subprocesos `ffmpeg`/`yt-dlp` inmediatamente).
    - `/pause` y `/resume`: Control de reproducción.
    - `/queue`: Listar las pistas en espera.
- [ ] Implementar desconexión automática por inactividad (ej. si el bot queda solo en el canal de voz o sin reproducir durante 3 minutos) para liberar memoria RAM en la VM.

## Fase 3: Pruebas Locales en Windows
- [ ] Ejecutar `cargo check` y `cargo clippy`.
- [ ] Probar ejecución local con `cargo run` contra un servidor de pruebas en Discord: verificar unión a voz, búsqueda por texto, URL directa de YouTube, cola de varias canciones y liberación de procesos hijos (`ffmpeg.exe` / `yt-dlp.exe`) al hacer `/stop`.

## Fase 4: Pipeline CI/CD con GitHub Actions
- [ ] Crear `.github/workflows/deploy.yml` ejecutándose en `ubuntu-22.04` (alinear trigger con el flujo de ramas acordado: `main` protegida, integración vía `dev`).
  - Cachear dependencias con `Swatinem/rust-cache@v2`.
  - Compilar `cargo build --release`.
  - Transferir `target/release/discord-music-bot` a `/opt/discordbot/app/bot.new` vía `appleboy/scp-action`.
  - Ejecutar intercambio atómico (`mv /opt/discordbot/app/bot.new /opt/discordbot/app/bot && chmod +x /opt/discordbot/app/bot`) y reiniciar (`sudo systemctl restart discord-bot`) vía `appleboy/ssh-action`.
- [ ] Configurar secretos en el repositorio de GitHub (`OCI_HOST`, `OCI_USER`, `OCI_SSH_KEY`).

## Fase 5: Puesta en Producción
- [ ] Hacer push/merge según el flujo acordado y verificar el despliegue exitoso en GitHub Actions.
- [ ] En la VM de Oracle Cloud, editar `/opt/discordbot/app/.env` con el token real de Discord.
- [ ] Ejecutar por única vez `sudo systemctl enable --now discord-bot` y auditar consumo con `systemctl status discord-bot` y `free -h`.
