# parley 사본 (usAgI)

crates.io의 `parley` 0.12.0과 같습니다. 다른 곳은 `Cargo.toml`의 두 군데뿐이고, `src`는 원본과 같습니다.

1. 단어 사전 기능을 비움

```toml
# 원본
complex-scripts = ["parley_engine/complex-scripts"]
# 사본
complex-scripts = []
```

2. `[lints.clippy]`, `[lints.rust]` 표를 뺌

   crates.io 의존성은 Cargo가 경고를 제한(`--cap-lints`)해서 빌드하지만 경로 의존성은 그렇지 않습니다. 표를 두면 새 Rust에서 원본의 `forbid`·`deny` 경고가 릴리스 빌드를 막을 수 있습니다. 만들어지는 코드는 같습니다.

## 이유

- Slint 1.19(`i-slint-core`)가 parley의 `complex-scripts`를 항상 켭니다. 끄는 설정이 없습니다.
- 그래서 설정 창에 중국어·일본어 단어 사전(2.01 MB)과 태국어·라오어·크메르어·미얀마어 사전(1.04 MB)이 들어갑니다.
- 설정 창 글자는 한국어·영어라 이 사전을 쓰지 않습니다.
- 이 기능을 끈 상태는 parley가 원래 지원하는 설정입니다. 사전이 없으면 parley가 그 문자들을 글자 단위로 나눕니다.
- 사전은 보안과 관계없는 데이터입니다. 사전을 읽는 `parley_engine`은 crates.io 원래 판을 그대로 씁니다.

측정(0.8.0, Windows 설정 창): 13.72 MB → 10.67 MB, gzip 6.57 MB → 4.39 MB.

## Slint를 올릴 때

이 사본은 원본의 수정(보안 수정 포함)을 자동으로 받지 않습니다. Slint가 쓰는 parley 버전이 바뀌면 `usagi-core`의 `vendor_patch` 테스트(CI와 릴리스에서 실행)가 실패합니다.

1. 새 버전의 원본을 받습니다: `cargo fetch` 뒤 `~/.cargo/registry/src/*/parley-<버전>`.
2. `src`, `Cargo.toml`, `README.md`, `LICENSE-APACHE`, `LICENSE-MIT`를 이 폴더에 덮어씁니다.
3. `Cargo.toml`의 `complex-scripts` 줄을 위처럼 비우고 `[lints.*]` 표를 뺍니다.
4. `src`가 원본과 같은지 확인합니다: `diff -r --strip-trailing-cr ~/.cargo/registry/src/*/parley-<버전>/src vendor/parley/src`.
5. Slint가 `complex-scripts`를 끌 수 있게 바뀌었으면 사본과 `[patch.crates-io]`를 지웁니다.

원본: https://github.com/linebender/parley (Apache-2.0 또는 MIT, `LICENSE-APACHE`·`LICENSE-MIT`). crates.io 체크섬 `61bd0c0c1737f0b3d3726dc06b225083af213b61913e4fbae1670613a106c6ce`.
