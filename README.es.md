# Crosspond

**Bots for Engineers.** Ejecuta tus agentes de programación en local (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx) y empareja las máquinas en las que confías para trabajar entre ellas. Sin cuentas ni servidores intermedios.

*[English](README.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | Español*

![App de escritorio de Crosspond](docs/media/readme/app-screenshot.jpg)

## Por qué los ingenieros eligen Crosspond

- **Thinking visible.** El razonamiento aparece en streaming junto a las llamadas a herramientas y se pliega después, para ver *por qué* actuó el agente y no solo su respuesta.
- **Paralelo por defecto.** Abre varios chats en paneles divididos, lanza chats laterales en lote, delega hilos en segundo plano a otros proveedores o dispositivos emparejados y despliega etapas de flujo en paralelo.
- **El modelo adecuado para cada tarea.** Elige agente, modelo y nivel de razonamiento por chat. Cambia de proveedor entre turnos, fija modelos en bots y presets o usa un modelo de decisión dedicado en los flujos de trabajo.
- **Contexto separado y ordenado.** Cada chat, chat lateral e hilo delegado mantiene su propia ventana de contexto. Un anillo de contexto en vivo, actividad plegable, listas de tareas, `/compact` y cola de mensajes mantienen en orden las sesiones largas.

## App de escritorio

Descarga la última versión desde [GitHub Releases](https://github.com/crcrworks/crosspond/releases/latest):

- **macOS** (Apple silicon, macOS 13+) — `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe` (o `.zip` portátil)
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz` (`x86_64` / `aarch64`), luego ejecuta `install.sh`

Todo queda en tu dispositivo. Construida con [zgx](https://github.com/zeronsh/zgx) (Rust nativo con interfaz Luau de recarga en caliente) y con actualización automática.

## Modo headless (CLI)

Ejecuta agentes en un servidor o VPS sin pantalla. Descomprime el tarball de Linux, ejecuta su `install.sh` (instala en `~/.zeron/app`) y usa la CLI `zeron` incluida:

```bash
zeron headless    # ejecuta el motor sin ventana
zeron status      # consulta el estado del espacio de trabajo y del motor
zeron update      # actualiza a la última versión
```

Para mantenerlo activo tras reiniciar (Linux systemd / macOS launchd):

```bash
zeron daemon install
zeron daemon start|stop|restart|status
```

## Trabajar entre máquinas

Empareja dos máquinas directamente para seguir y controlar agentes desde otro dispositivo:

- **Escritorio:** abre **Ajustes → Devices** para obtener la cadena de emparejamiento (o aprueba un equipo en tu tailnet).
- **Móvil:** elige **Connect to a computer** y pégala.

La conexión es directa, con certificado fijado y token bearer. Al desemparejar se elimina el enlace y la copia local sin afectar al host.

## Fork, patrocinadores y licencia

Crosspond es un fork de [Zeron](https://github.com/zeronsh/zeron) (MIT, © 2026 Wing), desarrollado en [crcrworks/crosspond](https://github.com/crcrworks/crosspond).

Gracias a [The Context Company](https://www.thecontextcompany.com/) por patrocinar Zeron. Puedes apoyar el proyecto original en [GitHub Sponsors](https://github.com/sponsors/zeronsh).

Publicado bajo la [licencia MIT](LICENSE). Consulta [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) para los avisos de copyright y atribuciones de terceros.

---

[Arquitectura](ARCHITECTURE.md) · [Guía de compilación](docs/BUILD.md) · [Edge y cuentas](docs/EDGE-AND-ACCOUNTS.md) · [Contribuir](CONTRIBUTORS.md) · [UI zgx](apps/zgx/README.md)
