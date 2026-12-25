# Crosspond

**Bots for Engineers — una interfaz de bots para ingenieros.** Ejecuta tus agentes de programación (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx) en local y empareja las máquinas en las que ya confías para trabajar entre ellas.

Los bots de uso general esconden el trabajo detrás de una burbuja de chat. Crosspond es una interfaz de bots hecha para trabajo de ingeniería: **Thinking** queda visible, las tareas corren en paralelo, cada trabajo puede elegir el agente, modelo y esfuerzo de razonamiento adecuados, y cada conversación conserva su propio contexto, que puedes ver y ordenar.

*[English](README.md) | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | Español*

![App de escritorio de Crosspond](docs/media/readme/app-screenshot.jpg)

## Por qué los ingenieros usan Crosspond

- **Thinking se ve.** El razonamiento del agente aparece como una fila propia junto a las herramientas en el grupo de actividad de la respuesta: se escribe mientras llega en streaming y se puede plegar después, para leer *por qué* actuó y no solo su respuesta final.
- **Trabajo en paralelo, no una sola cola.** Hasta seis chats pueden estar uno al lado del otro en paneles divididos en la interfaz por defecto. Los agentes pueden lanzar hasta 32 chats laterales independientes en una sola llamada y recoger las respuestas a medida que terminan, delegar hilos hijos que siguen trabajando en segundo plano en otros proveedores o dispositivos emparejados, y repartir etapas de un flujo de trabajo en contextos independientes. Véase [docs/mcp.md](docs/mcp.md#parallel-side-chats), [docs/delegation.md](docs/delegation.md) y [apps/zgx/docs/templates.md](apps/zgx/docs/templates.md).
- **El modelo adecuado para cada trabajo.** Cada chat tiene su propio agente, modelo, nivel de razonamiento y opciones de modelo en el compositor, y puede cambiar de proveedor entre turnos llevándose la conversación reciente. Los bots, subbots y presets fijan sus propios modelos, y las etapas de un flujo de trabajo pueden usar un modelo de decisión dedicado. Véase [docs/mcp.md](docs/mcp.md#switching-a-chats-provider).
- **Contexto separado y en orden.** Cada chat, chat lateral e hijo delegado conserva su propia transcripción y ventana de contexto. Un anillo de contexto bajo cada compositor muestra los tokens medidos y la capacidad restante (ámbar al 75 %, rojo al 90 %); las listas de tareas, el Thinking y las llamadas a herramientas plegados, el `/compact` nativo del proveedor cuando existe y la cola/guía mantienen ordenado el trabajo largo. Véase [docs/context-usage.md](docs/context-usage.md), [docs/harness-skill-completion.md](docs/harness-skill-completion.md) y [docs/reference/message-queue.md](docs/reference/message-queue.md).

## App de escritorio

Descarga la última versión de Crosspond para tu plataforma desde [GitHub Releases](https://github.com/crcrworks/crosspond/releases/latest):

- **macOS** (Apple silicon, macOS 13+) — `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe` (también se publica un `.zip` portátil)
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz` (`x86_64` o `aarch64`) y luego ejecuta el `install.sh` que incluye

No necesitas cuenta ni conexión a internet; las sesiones se quedan en tu dispositivo. La app de escritorio está construida sobre [zgx](https://github.com/zeronsh/zgx) (Rust nativo con interfaz Luau de recarga en caliente, plugins, plantillas y temas) y se actualiza sola.

## Modo headless (CLI)

Para servidores y otras máquinas sin pantalla, como un VPS que mantiene los agentes en ejecución después de cerrar tu portátil. La ruta de publicación soportada es Linux: descomprime el tarball de Linux anterior, ejecuta su `install.sh` y usa la CLI `zeron` incluida:

```bash
zeron headless    # ejecuta el motor sin ventana
zeron status      # modo del espacio de trabajo y estado del motor
zeron update      # actualizar a la última versión
```

El `install.sh` del tarball instala Crosspond en `~/.zeron/app`. En Linux (unidades de usuario de systemd) y macOS (launchd), `zeron daemon install` registra el motor headless como servicio en segundo plano que sobrevive a los reinicios, y `zeron daemon start|stop|restart|status` lo gestiona.

## Trabajar entre máquinas

Para lanzar un agente en una máquina y seguirlo o controlarlo desde otra, empareja las dos: **Ajustes → Devices** en el escritorio muestra la cadena de emparejamiento (o, en la misma tailnet, aparece y se aprueba una vez en el host), y **Connect to a computer** en el teléfono la recibe. El enlace es el certificado de esa máquina, fijado al emparejar, y su propio bearer: no hay cuenta ni servidor en medio, así que empareja solo máquinas de confianza. Al desemparejar se olvida el enlace y la copia de este dispositivo; el host conserva sus datos.

## Fork, patrocinadores y licencia

Crosspond es un **fork de [Zeron](https://github.com/zeronsh/zeron)** (MIT, © 2026 Wing), desarrollado en abierto en [crcrworks/crosspond](https://github.com/crcrworks/crosspond). El motor, el shell de escritorio y los clientes móviles son de Zeron, renombrados donde una persona los ve; Crosspond no tiene cuentas: una máquina abre su propio espacio de trabajo y otra máquina se alcanza emparejándola (ADR 0083). Cómo trata el fork el edge alojado y las cuentas está escrito en [docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md).

Gracias a [The Context Company](https://www.thecontextcompany.com/) por patrocinar Zeron, sobre el que se construye Crosspond. También puedes ayudar a financiar el desarrollo de Zeron río arriba [convirtiéndote en patrocinador en GitHub](https://github.com/sponsors/zeronsh).

---

¿Quieres contribuir o te interesa saber cómo funciona? Lee [ARCHITECTURE.md](ARCHITECTURE.md), [docs/BUILD.md](docs/BUILD.md), [docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md), [CONTRIBUTORS.md](CONTRIBUTORS.md) y [apps/zgx/README.md](apps/zgx/README.md).

Publicado bajo la [licencia MIT](LICENSE). Crosspond mantiene el aviso de copyright MIT de Zeron y la atribución de todo lo que Zeron incluye en [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
