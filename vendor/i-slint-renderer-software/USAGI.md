# i-slint-renderer-software 사본 (usAgI)

crates.io의 `i-slint-renderer-software` 1.19.1을 복사했습니다. 원본 체크섬은 `5ec483856c0dc16a6ad3d9048162231db2e018a389625967ce975ad8025d9b33`입니다. 라이선스와 저작권 표시는 원본 그대로 유지합니다.

## 수정 이유

Windows `ReusedBuffer`의 부분 다시 그리기에서 `PhysicalRegion::iter_box()`가 겹치는 더티 사각형을 돌려줄 수 있습니다. `path.rs`의 `render_path_with_style`이 각 사각형마다 반투명 Path의 채우기 또는 윤곽선을 그리면 교차 영역에 알파가 두 번 합성되어 색이 진해집니다.

`disjoint_boxes`는 앞서 받은 사각형을 새 사각형에서 빼고 남은 조각만 반환합니다. `render_path_with_style`은 이 겹치지 않는 조각으로 마스크를 한 번씩 그립니다. 마스크 생성과 다른 렌더링 코드는 원본과 같습니다. `Cargo.toml`에서는 경고를 오류로 높이는 lint 규칙을 빼되, `cbindgen`·`slint_nightly_test`의 잘못된 `unexpected_cfgs` 경고를 막는 upstream의 warn 수준 `check-cfg` 표를 유지합니다.

## Slint를 올릴 때

이 사본은 crates.io의 수정 사항을 자동으로 받지 않습니다. Slint가 새 renderer 버전을 사용하면 `usagi-core`의 `vendor_patch` 테스트가 실패합니다.

1. `cargo fetch` 후 `~/.cargo/registry/src/*/i-slint-renderer-software-<버전>`에서 새 원본과 체크섬을 확인합니다.
2. 새 원본의 파일을 이 폴더에 복사하고 `[lints.rust.unexpected_cfgs]`의 warn 수준 `check-cfg` 표를 유지합니다. 경로 의존성 빌드를 막는 `deny`·`forbid` 규칙이 있다면 제거합니다.
3. `path.rs`에 `disjoint_boxes` 패치와 단위 테스트를 다시 적용합니다. 새 Slint가 자체적으로 겹침을 없앴다면 패치와 `[patch.crates-io]`를 제거할 수 있습니다.
4. `cargo test --manifest-path vendor/i-slint-renderer-software/Cargo.toml --features path`와 `cargo test -p usagi-core`를 실행하고 `Cargo.lock`이 이 사본을 가리키는지 확인합니다.

원본: https://github.com/slint-ui/slint (`GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0`).
