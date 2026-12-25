# Crosspond

**Bots for Engineers — 엔지니어를 위한 Bot 인터페이스.** 코딩 에이전트(Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx)를 로컬에서 실행하고, 신뢰하는 기기들을 페어링해 함께 사용할 수 있습니다.

일반적인 Bot은 작업을 채팅 말풍선 뒤에 숨깁니다. Crosspond는 엔지니어링 작업을 위한 Bot 인터페이스입니다. **Thinking**은 그대로 보이고, 작업은 병렬로 실행되며, 작업마다 알맞은 에이전트·모델·추론 강도를 고를 수 있고, 대화마다 독립된 컨텍스트를 확인하고 정리할 수 있습니다.

*[English](README.md) | [简体中文](README.zh-CN.md) | 한국어 | [日本語](README.ja.md) | [Español](README.es.md)*

![Crosspond 데스크톱 앱](docs/media/readme/app-screenshot.jpg)

## 엔지니어가 Crosspond를 쓰는 이유

- **Thinking이 보입니다.** 에이전트의 추론은 답변의 활동 그룹 안에서 도구 옆의 별도 행으로 표시됩니다. 스트리밍 중에는 쓰여지는 대로 보이고 나중에 접을 수 있어, 최종 답변만이 아니라 왜 그렇게 했는지 읽을 수 있습니다.
- **하나의 큐가 아니라 병렬로 진행됩니다.** 기본 화면에서는 최대 6개의 채팅을 분할 패널에 나란히 놓을 수 있습니다. 에이전트는 한 번의 호출로 최대 32개의 독립적인 사이드 채팅을 띄우고 끝난 것부터 결과를 받을 수 있으며, 위임된 자식 스레드는 다른 provider나 페어링된 기기에서 백그라운드로 계속 일하고, 워크플로 단계는 독립된 컨텍스트로 팬아웃할 수 있습니다. [docs/mcp.md](docs/mcp.md#parallel-side-chats), [docs/delegation.md](docs/delegation.md), [apps/zgx/docs/templates.md](apps/zgx/docs/templates.md)를 참고하세요.
- **작업마다 알맞은 모델을 씁니다.** 채팅마다 컴포저에서 에이전트, 모델, 추론 강도, 모델 옵션을 고를 수 있고, 턴 사이에 provider를 바꾸면서 최근 대화를 이어갈 수 있습니다. Bot, 서브봇, 프리셋은 각자의 모델을 고정할 수 있고 워크플로 단계에는 판정 전용 모델을 쓸 수 있습니다. [docs/mcp.md](docs/mcp.md#switching-a-chats-provider)를 참고하세요.
- **컨텍스트는 나누고, 정리합니다.** 채팅, 사이드 채팅, 위임된 자식 스레드는 각자 독립된 트랜스크립트와 컨텍스트 창을 가집니다. 각 컴포저 아래의 컨텍스트 링이 측정된 토큰 수와 남은 용량을 보여 주고(75%에서 앰버, 90%에서 빨강), 할 일 목록, 접어 둔 Thinking과 도구 호출, 지원되는 provider의 기본 `/compact`, 큐/스티어가 긴 작업을 정리해 줍니다. [docs/context-usage.md](docs/context-usage.md), [docs/harness-skill-completion.md](docs/harness-skill-completion.md), [docs/reference/message-queue.md](docs/reference/message-queue.md)를 참고하세요.

## 데스크톱 앱

[GitHub Releases](https://github.com/crcrworks/crosspond/releases/latest)에서 플랫폼에 맞는 최신 Crosspond 릴리스를 내려받으세요.

- **macOS** (Apple Silicon, macOS 13+) — `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe` (포터블 `.zip`도 함께 배포됩니다)
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz` (`x86_64` 또는 `aarch64`)의 압축을 풀고 안에 있는 `install.sh` 실행

계정이나 네트워크 연결이 필요 없으며, 세션은 사용 중인 기기에 저장됩니다. 데스크톱 앱은 [zgx](https://github.com/zeronsh/zgx)(플러그인, 템플릿, 테마를 지원하는 네이티브 Rust + 핫 리로드 Luau UI)로 빌드되었으며 자동으로 업데이트됩니다.

## 헤드리스 실행 (CLI)

서버처럼 디스플레이가 없는 머신용입니다. 예를 들어 노트북을 닫은 뒤에도 에이전트를 계속 돌려 두는 VPS에 쓰면 됩니다. 릴리스에서 지원하는 경로는 Linux입니다. 위의 Linux tarball을 풀고 `install.sh`를 실행한 뒤, 함께 들어 있는 `zeron` CLI를 사용합니다.

```bash
zeron headless    # 창 없이 엔진 실행
zeron status      # 워크스페이스 모드와 엔진 상태 확인
zeron update      # 최신 릴리스로 업데이트
```

tarball의 `install.sh`는 Crosspond를 `~/.zeron/app`에 설치합니다. Linux(systemd user 유닛)와 macOS(launchd)에서는 `zeron daemon install`이 헤드리스 엔진을 재부팅 후에도 남는 백그라운드 서비스로 등록하고, `zeron daemon start|stop|restart|status`로 관리합니다.

## 여러 머신에서 작업하기

한 머신에서 시작한 에이전트를 다른 머신에서 이어서 보거나 조작하려면 두 머신을 페어링합니다. 데스크톱의 **설정 → Devices**가 페어링 문자열을 보여 주고(tailnet에 있다면 호스트에서 한 번 승인해도 찾습니다), 휴대폰의 **Connect to a computer**가 그것을 받습니다. 연결은 그 머신 자신의 인증서(페어링 시 고정)와 그 머신의 bearer로 이루어지며, 계정도 중간 서버도 없습니다. 신뢰하는 머신만 페어링하세요. 페어링을 해제하면 그 링크와 이 기기의 사본이 사라지고, 호스트의 데이터는 호스트에 남습니다.

## 포크, 후원 및 라이선스

Crosspond는 [Zeron](https://github.com/zeronsh/zeron)(MIT, © 2026 Wing)의 **포크**이며 [crcrworks/crosspond](https://github.com/crcrworks/crosspond)에서 공개적으로 개발됩니다. 엔진, 데스크톱 셸, 모바일 클라이언트는 Zeron의 것이고 사람이 보는 이름만 Crosspond로 바뀌었습니다. Crosspond에는 계정이 없습니다. 기기가 자기 워크스페이스를 열고 다른 기기와는 페어링으로 연결됩니다(ADR 0083). 이 포크가 호스팅 edge와 계정을 어떻게 다루는지는 [docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md)에 적혀 있습니다.

Crosspond가 기반으로 삼은 Zeron을 후원해 주신 [The Context Company](https://www.thecontextcompany.com/)에 감사드립니다. [GitHub에서 후원자가 되어](https://github.com/sponsors/zeronsh) 업스트림 Zeron 개발을 지원하실 수도 있습니다.

---

개발에 참여하고 싶거나 동작 방식이 궁금하다면 [ARCHITECTURE.md](ARCHITECTURE.md), [docs/BUILD.md](docs/BUILD.md), [docs/EDGE-AND-ACCOUNTS.md](docs/EDGE-AND-ACCOUNTS.md), [CONTRIBUTORS.md](CONTRIBUTORS.md), [apps/zgx/README.md](apps/zgx/README.md)를 확인하세요.

[MIT License](LICENSE)로 배포됩니다. Crosspond는 Zeron의 MIT 저작권 표시와 Zeron이 함께 포함하는 것들의 저작자 표시를 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)에 유지합니다.
