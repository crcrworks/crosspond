# Crosspond

**Bots for Engineers.** 코딩 에이전트(Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx)를 로컬에서 실행하고, 신뢰하는 기기를 페어링해 함께 사용할 수 있습니다. 계정도 중간 서버도 필요 없습니다.

*[English](README.md) | [简体中文](README.zh-CN.md) | 한국어 | [日本語](README.ja.md) | [Español](README.es.md)*

![Crosspond 데스크톱 앱](docs/media/readme/app-screenshot.jpg)

## 엔지니어가 Crosspond를 선택하는 이유

- **보이는 Thinking.** 추론 과정이 도구 호출과 함께 스트리밍으로 표시되고, 끝난 뒤 접어 둘 수 있습니다. 최종 답변뿐 아니라 왜 그렇게 판단했는지 바로 확인할 수 있습니다.
- **기본부터 병렬 실행.** 분할 패널에서 여러 채팅을 나란히 열고, 사이드 채팅을 한꺼번에 띄우며, 다른 provider나 페어링된 기기로 백그라운드 스레드를 위임하고, 워크플로 단계를 병렬로 펼칠 수 있습니다.
- **작업마다 알맞은 모델.** 채팅마다 에이전트, 모델, 추론 강도를 고를 수 있습니다. 턴 사이에 provider를 전환하고, Bot과 프리셋에 모델을 고정하며, 워크플로 단계를 전용 판정 모델로 보낼 수도 있습니다.
- **나누고 정리하는 컨텍스트.** 모든 채팅, 사이드 채팅, 위임된 스레드가 각자의 컨텍스트 창을 가집니다. 실시간 컨텍스트 링, 접이식 활동 목록, 할 일 목록, `/compact`, 메시지 큐로 긴 작업도 깔끔하게 유지됩니다.

## 데스크톱 앱

[GitHub Releases](https://github.com/crcrworks/crosspond/releases/latest)에서 최신 버전을 내려받으세요.

- **macOS** (Apple Silicon, macOS 13+) — `zeron-<version>-macos-arm64.dmg`
- **Windows** — `zeron-<version>-windows-x86_64-setup.exe` (포터블 `.zip`도 제공)
- **Linux** — `zeron-<version>-linux-<arch>.tar.gz` (`x86_64` / `aarch64`) 압축 해제 후 `install.sh` 실행

모든 세션은 기기에 로컬로 저장됩니다. [zgx](https://github.com/zeronsh/zgx)(네이티브 Rust + 핫 리로드 Luau UI)로 빌드되었으며 자동으로 업데이트됩니다.

## 헤드리스 실행 (CLI)

화면이 없는 서버나 VPS에서도 에이전트를 돌릴 수 있습니다. Linux tarball을 풀고 `install.sh`를 실행하면 `~/.zeron/app`에 설치되며, 포함된 `zeron` CLI를 사용할 수 있습니다.

```bash
zeron headless    # 창 없이 엔진 실행
zeron status      # 워크스페이스 및 엔진 상태 확인
zeron update      # 최신 버전으로 업데이트
```

재부팅 후에도 자동 실행하려면 (Linux systemd / macOS launchd):

```bash
zeron daemon install
zeron daemon start|stop|restart|status
```

## 여러 기기에서 작업하기

기기끼리 직접 페어링해 다른 기기에서 에이전트를 확인하고 조작할 수 있습니다.

- **데스크톱:** **설정 → Devices**에서 페어링 문자열을 확인하거나 tailnet의 기기를 승인합니다.
- **모바일:** **Connect to a computer**를 선택해 붙여 넣습니다.

고정된 기기 인증서와 bearer 토큰으로 직접 연결됩니다. 페어링을 해제하면 이 기기의 연결과 사본만 삭제되며, 호스트 데이터는 유지됩니다.

## 포크, 후원 및 라이선스

Crosspond는 [Zeron](https://github.com/zeronsh/zeron)(MIT, © 2026 Wing)의 포크이며 [crcrworks/crosspond](https://github.com/crcrworks/crosspond)에서 개발됩니다.

Zeron을 후원해 주신 [The Context Company](https://www.thecontextcompany.com/)에 감사드립니다. 업스트림 Zeron은 [GitHub Sponsors](https://github.com/sponsors/zeronsh)에서 후원할 수 있습니다.

[MIT License](LICENSE)로 배포됩니다. 업스트림 저작권과 서드파티 고지는 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)에서 확인할 수 있습니다.

---

[아키텍처](ARCHITECTURE.md) · [빌드 가이드](docs/BUILD.md) · [Edge 및 계정](docs/EDGE-AND-ACCOUNTS.md) · [기여하기](CONTRIBUTORS.md) · [zgx UI](apps/zgx/README.md)
