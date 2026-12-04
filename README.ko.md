# lu

lumiknit's Micro Editor

## 만든 계기

기존 에디터에 이런저런 불만이 있었음.

- Tree-sitter, LSP 가 최소한 지원되는 에디터가 필요하였음.
- Helix 는 다 좋으나 Modal Editor 여서 CJK 와 호환이 좋지 않음. Normal 모드로 빠진 경우에 한국어 입력 상태라면 한영전환을 매번 해야함.
  - 비슷한 이유로 vim, nvim 등도 불만이 있었음.
- Zed 는 좋지만 과함. AI 등을 제외하고 순수하게 빨리 실행되고 빨리 끌 수 있는 에디터를 원함.
- 그 외 Emacs 등은 가볍고 빠릿하다는 느낌이 아니었음.

그래서 Terminal 에서 사용가능하고, modal 이 아니고 (정확하게는 CJK 상태에서도 modifer 등과 같이 사용하면 한영전환 없이 기능들을 다 쓸 수 있는), Tree-sitter 및 LSP 가 들어간 그 자체로 완결성 있는 에디터를 원했음.

## 목표

아래를 구현하는 것이 목표임.

- Non-modal editor
- Terminal-based. 특히 빠르게 터미널로 복귀하고 다시 들어와서 편집하는 것이 중요.
- No Extension. 확장 없이 필요한 기능만 제공하고, 다른 Tree-sitter, LSP 등 연결할 수 있는 기능만 제공.
- Theme: 기본 테마는 ANSI 로만 구성, 라이트/다크 모두 문제 없는 색상만 사용
- 설정은 그냥 써도 다른 IDE 기본 설정 정도를 제공. (자동완성이나 인덴트, 공백 등)
- 선택, 멀티커서와 함께 Shell 등을 쓸 수 있게 함.
- 익숙한 UI 등. Ctrl+C 등 익숙한 기본 키바인딩, 커맨드 팔레트.
- 컴팩트한 크기
- Tree-sitter 는 wasm 으로만 사용 (샌드박싱)
- 설정 파일은 1개 파일로만 구성 가능.

## 설치

`lu` 는 현재 직접 코드로부터 설치만 가능합니다. Windows 및 MacOS 에서 테스트 되었습니다만 linux 등 unix 환경에서도 대부분 동작할 것으로 보입니다.

### 의존성

- `rust`: `cargo` 등
- `cmake`: 에디터 빌드 시 tree-sitter 를 wasm 으로 사용하기 위해 필요합니다.
- `git`, `tree-sitter-cli`: 에디터 사용할 때 tree-sitter 용 wasm 빌드 시 필요합니다.
- `curl`: Tree-sitter 설정을 그냥 다운로드 받는 경우 등.

### 에디터 빌드

에디터 빌드 시에 `rustc`, `cargo` 및 `cmake` 가 실행 경로에 있는지 확인해주세요.

```bash
cargo install --git https://github.com/lumiknit/lumiknit-micro-editor

# Or, clone and cargo install --path .
```

설치 후에는 `.cargo/bin` 폴더에 `lu` 가 추가됩니다.

### Language Settings

문법 하이라이팅 및 일부 기능은 tree-sitter grammar 를 요구합니다.
Tree-sitter 는 `.wasm` 으로만 사용하게 되며, `.wasm` 및 하이라이팅용 쿼리 `.scm`
을 직접 지정하거나 아니면 특정 git 경로를 클론하여 사용합니다.

기본적으로 언어들의 tree-sitter 소스 경로 및 자주 쓰이는 LSP 바이너리 이름은
지정되어 있습니다. LSP 는 알아서 설치를 해야하며, tree-sitter grammar 는
아래와 같이 설치할 수 있습니다.

```bash
# 에디터에 빌트인 되어 있는 언어 목록 출력 (언어 종류 및 lsp 기본 바이너리 출력)
lu --languages

# Tree-sitter 빌드를 위한 도구 설치
cargo install tree-sitter-cli

# 언어 하나 설치
lu --update-grammars rust

# 모든 언어 설치 (오래 걸림!)
lu --update-grammars all
```

모든 설치 파일은 `$HOME/.lu` 에 설치됩니다.

만약 `.wasm`, `.scm` 에 대해서 다운로드 경로를 지정하고 싶다면 설정파일에서 설정할 수 있습니다.
언어의 기본 설정 (config 파일에 들어가는 것) 은 아래 명령어로 조회 가능합니다.

```bash
lu --language rust
```

위 결과를 설정파일에 넣고 수정해서 사용 가능합니다.

LSP 의 경우에는 타입에 따라서 하나 또는 여러 개를 동시에 쓸 수 있습니다.

- Go 같은 경우는 `gopls` 만 사용.
- Python 같은 경우에는 Slot1 에 `ty`, `pylsp` 중 하나만 쓰도록 하며, Slot2 에 `ruff` 가 지정되어 있어 2개를 동시에 사용 가능.

### 설정파일

설정파일은 `$HOME/.lu/config.toml` 을 사용합니다.
경로를 모를 때는 `lu --home-dir` 로 볼 수 있습니다.

기본 설정은 `lu --config` 로 확인 가능합니다.

### 키맵

`config.toml` 에 키맵 추가 설정 가능합니다.

키맵에 세트가 있어서 `keymap.mount` 에 기술된 순서대로 세팅을 합니다.
기본값으로 `alty, core, user` 순으로 되어 있어 이 순서로 적용됩니다.
(나중에 나온 것이 이전 것을 덮어씁니다.)

- alty 는 https://github.com/lumiknit/alty-key-map 를 참고해주세요.
- core 에는 일반 잘 알려진 키맵등이 포함된 기본 키맵입니다.
  - ctrl 기반으로 동작하며
  - `^s` 저장, `^q` 종료, `^a` 전체선택, `^f` 검색
  - `^z`, `^Z` 실행취소 / 재실행
  - `^x`, `^c`, `^v` 등 클립보드
  - `^p` goto palette, `^P` 커맨드 팔레트 (VS Code 와 비슷하게 goto palette 접두사 `/`, `:`, `@` `>` 등에 따라 동작이 바뀝니다.)
  - 추가적으로 일부 2단계 동작 `^g` (GOTO), `^l` (LSP), `^k` (Selection), `^t` (Window/Buffer) 이 있습니다.

### 그 외

이외에는 `lu --help` 에 있는 명령들을 참고해주세요.
