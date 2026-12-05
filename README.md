# Discord Music Bot

![Rust 2021](https://img.shields.io/badge/rust-2021-orange)
![Discord](https://img.shields.io/badge/Discord-bot-5865F2)

Bot de Discord que reproduce música en canales de voz desde URLs o búsquedas de YouTube y encola listas completas sin crear archivos temporales: el audio se transmite directamente con `yt-dlp` y Songbird. Cada servidor tiene su propia cola, precarga la siguiente pista y se desconecta solo cuando se queda inactivo.

## Funcionalidades

- **Reproducir un video o una búsqueda (`/play`):** escribe una URL de YouTube o un texto y el bot se une a tu canal de voz, resuelve el primer resultado y empieza a reproducirlo. Una URL de video que incluya `list=` se reproduce como un solo video.
- **Encolar una playlist completa (`/playlist`):** pasa una URL con `list=` y opcionalmente un límite de pistas (1-100, 50 por defecto). Omite videos privados, eliminados y directos, y añade la lista al final de la cola si ya había música sonando.
- **Saltar, pausar y reanudar (`/skip`, `/pause`, `/resume`):** controla la pista actual sin salir del canal de voz.
- **Detener y limpiar (`/stop`):** corta la reproducción, vacía la cola del servidor y desconecta al bot; también cancela las búsquedas que estuvieran en curso.
- **Consultar la cola (`/queue`):** muestra la pista actual y las pendientes, con título y duración (hasta 10 entradas por vista).
- **Mezclar la cola (`/shuffle`):** reorganiza al azar las pistas en espera (las que ya están en cola y las pendientes de una playlist), manteniendo la canción actual.
- **Respuestas en español con embeds:** los mensajes del bot (reproducción, cola, avisos y errores) se muestran en español dentro de embeds de Discord, con miniatura cuando está disponible.
- **Precarga eficiente:** resuelve la siguiente pista unos segundos antes de que termine la actual (30 s por defecto), con un máximo de dos extracciones de `yt-dlp` en paralelo; si una pista falla de forma transitoria tres veces seguidas, avisa y detiene la playlist.
- **Limpieza automática por inactividad:** tras 3 minutos sin reproducción, libera la voz, la cola y los procesos `yt-dlp`/`ffmpeg` asociados.
- **Streaming sin descargas locales:** el audio se envía por red directamente al reproductor de voz; en producción puede salir por un proxy SOCKS local sin afectar a Discord.

## Requisitos previos

- **Rust estable (edición 2021) y Cargo.** En Windows, el host esperado es `x86_64-pc-windows-msvc` (el predeterminado de rustup).
- **Herramientas nativas de compilación.** En Windows: Visual Studio 2022 Build Tools (o Visual Studio completo) con la carga *Desktop development with C++* —compilador MSVC v143 y Windows SDK— y CMake en el `PATH`. `libopus_sys`, que entra a través de Songbird, se compila con `cmake`/`cc`, y `ring` (TLS) también usa `cc`. En Ubuntu, la CI instala `pkg-config`, `libopus-dev` y `cmake`.
- **`ffmpeg` y `yt-dlp`** instalados y disponibles en el `PATH`.
- **Git** para clonar el repositorio.
- **Un token de bot de Discord** con los intents de servidor y estados de voz activados, invitado con los scopes `bot` y `applications.commands` y con permisos para entrar y hablar en canales de voz.
- **Opcional:** un proxy SOCKS local (por ejemplo Cloudflare WARP en modo proxy) solo si la red del servidor necesita salir por él.

## Instalación

1. Clona el repositorio y entra en él:

   ```bash
   git clone https://github.com/SebaGallegos/chinibot.git
   cd chinibot
   ```

2. Instala las herramientas de compilación y los binarios de audio.

   En **Windows (PowerShell)**, si aún no los tienes:

   ```powershell
   winget install --id Git.Git -e --accept-package-agreements --accept-source-agreements
   winget install --id Rustlang.Rustup -e --accept-package-agreements --accept-source-agreements
   winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended" --accept-package-agreements --accept-source-agreements
   winget install --id Kitware.CMake -e --accept-package-agreements --accept-source-agreements
   winget install --id Gyan.FFmpeg -e --accept-package-agreements --accept-source-agreements
   winget install --id yt-dlp.yt-dlp -e --accept-package-agreements --accept-source-agreements
   ```

   Reinicia la terminal y verifica que todo está en el `PATH`:

   ```powershell
   rustc -vV
   cmake --version
   ffmpeg -version
   yt-dlp --version
   ```

   `rustc -vV` debe mostrar `host: x86_64-pc-windows-msvc`. Si muestra `x86_64-pc-windows-gnu`, cambia con `rustup default stable-x86_64-pc-windows-msvc`.

   En **Linux**, instala `ffmpeg` y `yt-dlp` según tu distro (en Ubuntu 22.04, `sudo apt install ffmpeg` y el binario standalone de `yt-dlp` descrito en [`docs/infrastructure.md`](docs/infrastructure.md)); para compilar hacen falta `pkg-config`, `libopus-dev` y `cmake`, como instala la CI.

3. Crea tu archivo de configuración y pega tu token de Discord en `DISCORD_TOKEN`:

   ```bash
   cp .env.example .env
   ```

   En PowerShell usa `Copy-Item .env.example .env`. Nunca subas `.env` al repositorio.

4. Compila el binario (o salta directamente a `cargo run` en el siguiente apartado):

   ```bash
   cargo build
   ```

   El build `--release` y el despliegue los ejecuta GitHub Actions en Ubuntu 22.04; no compiles en release en la VM de producción.

## Configuración

La configuración se lee de `.env` al arrancar (`dotenvy`). También puede inyectarse como variables de entorno, que es lo que hace systemd en producción.

| Variable | Descripción | Requerida | Ejemplo / Valor por defecto |
| --- | --- | --- | --- |
| `DISCORD_TOKEN` | Token del bot de Discord; si falta o está vacío el programa termina. | Sí | `MTIzNDU2...` |
| `RUST_LOG` | Nivel de logs de `tracing`. | No | `info` |
| `YTDLP_PROXY` | Proxy SOCKS solo para las descargas de stream de Songbird; déjalo vacío en local. | No | `socks5h://127.0.0.1:40000` |
| `PLAYLIST_MAX_TRACKS` | Máximo de pistas encoladas por `/playlist` (1-100). | No | `50` |
| `PREFETCH_LEAD_SECS` | Segundos antes del final de la pista para resolver la siguiente (5-120). | No | `30` |

## Uso

Arranca el bot con:

```bash
cargo run
```

Al iniciarse registra los comandos globalmente e imprime `Logged in as <nombre>`. Úsalo en un servidor y entra en un canal de voz antes de ejecutar un comando.

| Comando | Efecto |
| --- | --- |
| `/play query:<URL o búsqueda>` | Reproduce el video o el primer resultado de la búsqueda; si ya suena algo, lo añade a la cola. |
| `/playlist url:<URL con list=> [limit:<1-100>]` | Encola hasta `limit` pistas de la playlist (por defecto, el tope configurado). |
| `/skip` | Pasa a la siguiente pista. |
| `/pause` | Pausa la pista actual. |
| `/resume` | Reanuda la pista actual. |
| `/stop` | Detiene la música, vacía la cola y desconecta al bot. |
| `/queue` | Muestra la pista actual y las pendientes del servidor. |
| `/shuffle` | Mezcla aleatoriamente las pistas en espera. |

Ejemplos escritos en el chat de Discord:

```text
/play query:never gonna give you up
/play query:https://www.youtube.com/watch?v=dQw4w9WgXcQ
/playlist url:https://www.youtube.com/playlist?list=PL123456789 limit:20
```

Si introduces una URL de playlist en `/play`, el bot te indicará que uses `/playlist` para expandirla. Los videos no disponibles se omiten y se notifica en el canal; las pistas de una playlist se resuelven poco antes de que suene cada una, no todas de golpe.

## Documentación

- [`docs/infrastructure.md`](docs/infrastructure.md): servidor, servicio systemd, WARP y pipeline de CI/CD.
- [`docs/runtime-notes.md`](docs/runtime-notes.md): hallazgos de producción y ajustes de `yt-dlp`.
- [`docs/plan.md`](docs/plan.md): roadmap de implementación.
- [`AGENTS.md`](AGENTS.md): convenciones y reglas de desarrollo.

## Estructura del proyecto

```text
chinibot/
├── src/
│   ├── main.rs               # arranque, intents y apagado limpio
│   ├── commands/             # comandos slash (/play, /playlist, /queue, ...)
│   ├── playlist.rs           # cola por servidor y política de prefetch
│   └── ytdlp.rs              # extracción de metadatos y listas
├── docs/                     # infraestructura, roadmap y notas de producción
├── .github/workflows/        # build release y despliegue en GitHub Actions
├── .env.example              # plantilla de configuración
└── Cargo.toml
```

## Licencia

Distribuido bajo la licencia [MIT](LICENSE). Puedes usar, modificar y redistribuir el proyecto, incluso con fines comerciales, siempre que conserves el aviso de copyright y el texto de la licencia.
