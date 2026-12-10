# Zeron

Controla tus agentes de programación (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx) de forma local por defecto, con sincronización opcional entre varios dispositivos.

*[English](README.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | Español*

![App de escritorio de Zeron](docs/media/readme/app-screenshot.jpg)

## App de escritorio

Descarga la última versión para tu plataforma desde [GitHub Releases](https://github.com/zeronsh/zeron/releases/latest):

- **macOS** (Apple silicon, macOS 13+) — `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe`
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz` y luego ejecuta el `install.sh` que incluye

No necesitas cuenta ni conexión a internet; las sesiones se quedan en tu dispositivo. La app de escritorio está construida sobre [zgx](https://zgx.zeron.sh) (Rust nativo con interfaz Luau de recarga en caliente, plugins, plantillas y temas) y se actualiza sola.

## Modo headless (CLI)

Para servidores y otras máquinas sin pantalla, como un VPS que mantiene los agentes en ejecución después de cerrar tu portátil. Solo Linux:

```bash
curl -fsSL https://zeron.sh/install.sh | sh
zeron status
```

El instalador arranca el motor como un servicio en segundo plano que sobrevive a los reinicios.

```bash
zeron status      # modo local/sincronizado y estado del motor
zeron update      # actualizar a la última versión
zeron daemon start|stop|restart|status
```

## Trabajar entre máquinas

Para lanzar un agente en una máquina y seguirlo o controlarlo desde otra, empareja las dos: **Ajustes → Devices** en el escritorio muestra la cadena de emparejamiento (o, en la misma tailnet, aparece y se aprueba una vez en el host), y **Connect to a computer** en el teléfono la recibe. El enlace es el certificado de esa máquina, fijado al emparejar, y su propio bearer: no hay cuenta ni servidor en medio, así que empareja solo máquinas de confianza. Al desemparejar se olvida el enlace y la copia de este dispositivo; el host conserva sus datos.

## Patrocinadores

Gracias a [The Context Company](https://www.thecontextcompany.com/) por patrocinar Zeron. Tú también puedes ayudar a financiar el desarrollo de Zeron [convirtiéndote en patrocinador en GitHub](https://github.com/sponsors/zeronsh).

---

¿Quieres contribuir o te interesa saber cómo funciona? [Pregúntale a DeepWiki](https://deepwiki.com/zeronsh/zeron), lee [ARCHITECTURE.md](ARCHITECTURE.md) o consulta [CONTRIBUTORS.md](CONTRIBUTORS.md) y [apps/zgx/README.md](apps/zgx/README.md).

Publicado bajo la [licencia MIT](LICENSE).
