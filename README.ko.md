# Zeron

코딩 에이전트(Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx)를 기본적으로 로컬에서 관리하고, 필요하면 여러 기기 간 동기화도 사용할 수 있습니다.

*[English](README.md) | [简体中文](README.zh-CN.md) | 한국어 | [日本語](README.ja.md) | [Español](README.es.md)*

![Zeron 데스크톱 앱](docs/media/readme/app-screenshot.jpg)

## 데스크톱 앱

[GitHub Releases](https://github.com/zeronsh/zeron/releases/latest)에서 플랫폼에 맞는 최신 버전을 내려받으세요.

- **macOS** (Apple Silicon, macOS 13+) — `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe`
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz`의 압축을 풀고 안에 있는 `install.sh` 실행

계정이나 네트워크 연결이 필요 없으며, 세션은 사용 중인 기기에 저장됩니다. 데스크톱 앱은 [zgx](https://zgx.zeron.sh)(플러그인, 템플릿, 테마를 지원하는 네이티브 Rust + 핫 리로드 Luau UI)로 빌드되었으며 자동으로 업데이트됩니다.

## 헤드리스 실행 (CLI)

서버처럼 디스플레이가 없는 머신용입니다. 예를 들어 노트북을 닫은 뒤에도 에이전트를 계속 돌려 두는 VPS에 쓰면 됩니다. Linux만 지원합니다.

```bash
curl -fsSL https://zeron.sh/install.sh | sh
zeron status
```

설치 스크립트는 엔진을 백그라운드 서비스로 실행하며, 재부팅 후에도 자동으로 다시 시작됩니다.

```bash
zeron status      # 로컬/동기화 모드와 엔진 상태 확인
zeron update      # 최신 버전으로 업데이트
zeron daemon start|stop|restart|status
```

## 여러 머신에서 작업하기

한 머신에서 시작한 에이전트를 다른 머신에서 이어서 보거나 조작하려면 두 머신을 페어링합니다. 데스크톱의 **설정 → Devices** 가 페어링 문자열을 보여 주고(tailnet에 있다면 호스트에서 한 번 승인해도 찾습니다), 휴대폰의 **Connect to a computer** 가 그것을 받습니다. 연결은 그 머신 자신의 인증서(페어링 시 고정)와 그 머신의 bearer로 이루어지며, 계정도 중간 서버도 없습니다. 신뢰하는 머신만 페어링하세요. 페어링을 해제하면 그 링크와 이 기기의 사본이 사라지고, 호스트의 데이터는 호스트에 남습니다.

## 후원

Zeron을 후원해 주신 [The Context Company](https://www.thecontextcompany.com/)에 감사드립니다. [GitHub에서 후원자가 되어](https://github.com/sponsors/zeronsh) Zeron 개발을 지원하실 수도 있습니다.

---

개발에 참여하고 싶거나 동작 방식이 궁금하다면 [Ask DeepWiki](https://deepwiki.com/zeronsh/zeron), [ARCHITECTURE.md](ARCHITECTURE.md), [CONTRIBUTORS.md](CONTRIBUTORS.md), [apps/zgx/README.md](apps/zgx/README.md)를 확인하세요.

[MIT License](LICENSE)로 배포됩니다.
