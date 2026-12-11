//! 공급자 로고 (위젯/메뉴에서 어느 서비스인지 보여 줌).
//!
//! 경로 데이터: simple-icons 13.21.0 (CC0 1.0, https://simpleicons.org).
//! Antigravity: CodexBar(MIT, https://github.com/steipete/CodexBar)의 아이콘 경로를 24 기준으로 줄임.
//! 로고 자체는 각 회사의 상표이며, 어떤 서비스의 사용량인지 표시하는 용도로만 씁니다.

use crate::engine::ProviderId;
use crate::rabbit::Canvas;
use std::sync::Mutex;
use tiny_skia::{Path, PathBuilder, Transform};

const CLAUDE: &str = "m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z";

const OPENAI: &str = "M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.4998 2.6069 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z";

const ANTIGRAVITY: &str = "M20.4682 21.1272C21.6319 21.9999 23.3774 21.4181 21.7773 19.8181C16.9773 15.1636 17.9955 2.3636 12.0319 2.3636C6.0682 2.3636 7.0864 15.1636 2.2864 19.8181C0.541 21.5636 2.4319 21.9999 3.5955 21.1272C8.1046 18.0727 7.8137 12.6909 12.0319 12.6909C16.2501 12.6909 15.9592 18.0727 20.4682 21.1272Z";
const COPILOT: &str = "M23.922 16.997C23.061 18.492 18.063 22.02 12 22.02 5.937 22.02.939 18.492.078 16.997A.641.641 0 0 1 0 16.741v-2.869a.883.883 0 0 1 .053-.22c.372-.935 1.347-2.292 2.605-2.656.167-.429.414-1.055.644-1.517a10.098 10.098 0 0 1-.052-1.086c0-1.331.282-2.499 1.132-3.368.397-.406.89-.717 1.474-.952C7.255 2.937 9.248 1.98 11.978 1.98c2.731 0 4.767.957 6.166 2.093.584.235 1.077.546 1.474.952.85.869 1.132 2.037 1.132 3.368 0 .368-.014.733-.052 1.086.23.462.477 1.088.644 1.517 1.258.364 2.233 1.721 2.605 2.656a.841.841 0 0 1 .053.22v2.869a.641.641 0 0 1-.078.256Zm-11.75-5.992h-.344a4.359 4.359 0 0 1-.355.508c-.77.947-1.918 1.492-3.508 1.492-1.725 0-2.989-.359-3.782-1.259a2.137 2.137 0 0 1-.085-.104L4 11.746v6.585c1.435.779 4.514 2.179 8 2.179 3.486 0 6.565-1.4 8-2.179v-6.585l-.098-.104s-.033.045-.085.104c-.793.9-2.057 1.259-3.782 1.259-1.59 0-2.738-.545-3.508-1.492a4.359 4.359 0 0 1-.355-.508Zm2.328 3.25c.549 0 1 .451 1 1v2c0 .549-.451 1-1 1-.549 0-1-.451-1-1v-2c0-.549.451-1 1-1Zm-5 0c.549 0 1 .451 1 1v2c0 .549-.451 1-1 1-.549 0-1-.451-1-1v-2c0-.549.451-1 1-1Zm3.313-6.185c.136 1.057.403 1.913.878 2.497.442.544 1.134.938 2.344.938 1.573 0 2.292-.337 2.657-.751.384-.435.558-1.15.558-2.361 0-1.14-.243-1.847-.705-2.319-.477-.488-1.319-.862-2.824-1.025-1.487-.161-2.192.138-2.533.529-.269.307-.437.808-.438 1.578v.021c0 .265.021.562.063.893Zm-1.626 0c.042-.331.063-.628.063-.894v-.02c-.001-.77-.169-1.271-.438-1.578-.341-.391-1.046-.69-2.533-.529-1.505.163-2.347.537-2.824 1.025-.462.472-.705 1.179-.705 2.319 0 1.211.175 1.926.558 2.361.365.414 1.084.751 2.657.751 1.21 0 1.902-.394 2.344-.938.475-.584.742-1.44.878-2.497Z";
const CURSOR: &str = "M11.503.131 1.891 5.678a.84.84 0 0 0-.42.726v11.188c0 .3.162.575.42.724l9.609 5.55a1 1 0 0 0 .998 0l9.61-5.55a.84.84 0 0 0 .42-.724V6.404a.84.84 0 0 0-.42-.726L12.497.131a1.01 1.01 0 0 0-.996 0M2.657 6.338h18.55c.263 0 .43.287.297.515L12.23 22.918c-.062.107-.229.064-.229-.06V12.335a.59.59 0 0 0-.295-.51l-9.11-5.257c-.109-.063-.064-.23.061-.23";
const GROK: &str = "M9.27 15.29l7.978-5.897c.391-.29.95-.177 1.137.272.98 2.369.542 5.215-1.41 7.169-1.951 1.954-4.667 2.382-7.149 1.406l-2.711 1.257c3.889 2.661 8.611 2.003 11.562-.953 2.341-2.344 3.066-5.539 2.388-8.42l.006.007c-.983-4.232.242-5.924 2.75-9.383.06-.082.12-.164.179-.248l-3.301 3.305v-.01L9.267 15.292ZM7.623 16.723c-2.792-2.67-2.31-6.801.071-9.184 1.761-1.763 4.647-2.483 7.166-1.425l2.705-1.25a7.808 7.808 0 0 0-1.829-1A8.975 8.975 0 0 0 5.984 5.83c-2.533 2.536-3.33 6.436-1.962 9.764 1.022 2.487-.653 4.246-2.34 6.022-.599.63-1.199 1.259-1.682 1.925l7.62-6.815Z";
const GEMINI: &str = "M11.04 19.32Q12 21.51 12 24q0-2.49.93-4.68.96-2.19 2.58-3.81t3.81-2.55Q21.51 12 24 12q-2.49 0-4.68-.93a12.3 12.3 0 0 1-3.81-2.58 12.3 12.3 0 0 1-2.58-3.81Q12 2.49 12 0q0 2.49-.96 4.68-.93 2.19-2.55 3.81a12.3 12.3 0 0 1-3.81 2.58Q2.49 12 0 12q2.49 0 4.68.96 2.19.93 3.81 2.55t2.55 3.81";
// Official 24×24 brand glyphs supplied as Simple Icons / static SVG assets.
const WINDSURF: &str = "M23.55 5.067c-1.2038-.002-2.1806.973-2.1806 2.1765v4.8676c0 .972-.8035 1.7594-1.7597 1.7594-.568 0-1.1352-.286-1.4718-.7659l-4.9713-7.1003c-.4125-.5896-1.0837-.941-1.8103-.941-1.1334 0-2.1533.9635-2.1533 2.153v4.8957c0 .972-.7969 1.7594-1.7596 1.7594-.57 0-1.1363-.286-1.4728-.7658L.4076 5.1598C.2822 4.9798 0 5.0688 0 5.2882v4.2452c0 .2147.0656.4228.1884.599l5.4748 7.8183c.3234.462.8006.8052 1.3509.9298 1.3771.313 2.6446-.747 2.6446-2.0977v-4.893c0-.972.7875-1.7593 1.7596-1.7593h.003a1.798 1.798 0 0 1 1.4718.7658l4.9723 7.0994c.4135.5905 1.05.941 1.8093.941 1.1587 0 2.1515-.9645 2.1515-2.153v-4.8948c0-.972.7875-1.7594 1.7596-1.7594h.194a.22.22 0 0 0 .2204-.2202v-4.622a.22.22 0 0 0-.2203-.2203Z";
const JETBRAINS: &str = "M2.345 23.997A2.347 2.347 0 0 1 0 21.652V10.988C0 9.665.535 8.37 1.473 7.433l5.965-5.961A5.01 5.01 0 0 1 10.989 0h10.666A2.347 2.347 0 0 1 24 2.345v10.664a5.056 5.056 0 0 1-1.473 3.554l-5.965 5.965A5.017 5.017 0 0 1 13.007 24v-.003H2.345Zm8.969-6.854H5.486v1.371h5.828v-1.371ZM3.963 6.514h13.523v13.519l4.257-4.257a3.936 3.936 0 0 0 1.146-2.767V2.345c0-.678-.552-1.234-1.234-1.234H10.989a3.897 3.897 0 0 0-2.767 1.145L3.963 6.514Zm-.192.192L2.256 8.22a3.944 3.944 0 0 0-1.145 2.768v10.664c0 .678.552 1.234 1.234 1.234h10.666a3.9 3.9 0 0 0 2.767-1.146l1.512-1.511H3.771V6.706Z";
const KIRO: &str = "M4.594 6.677C6.67-2.226 18.746-2.211 21.16 6.632c.353 1.297 1.725 7.582-1.673 13.747-1.545 2.797-5.841 5.49-6.99 1.883C8.6 25.477 3.315 24.1 5.789 18.609l-.318.143c-3.57 1.305-3.863-1.208-3.173-2.513.45-.84.727-1.335.937-1.897.353-.975.458-1.568.593-2.498.27-1.837.277-3.607.765-5.167zm8.37.01a.92.92 0 00-.81.428c-.217.323-.33.825-.33 1.462 0 .705.15 1.89 1.14 1.89h.008c.757 0 1.214-.705 1.214-1.89 0-.622-.127-1.125-.367-1.455a1.014 1.014 0 00-.855-.435zm4.08 0a.92.92 0 00-.81.428c-.217.323-.33.825-.33 1.462 0 .705.15 1.89 1.14 1.89h.008c.757 0 1.215-.705 1.215-1.89 0-.622-.128-1.125-.368-1.455a1.014 1.014 0 00-.855-.435z";

const OPENROUTER: &str = "M18.654 3.87a5.087 5.087 0 110 10.174L23.7 19.09c.64.641.187 1.737-.72 1.737H8.48a8.479 8.479 0 010-16.958h10.175zM8.479 7.26a5.087 5.087 0 100 10.176 5.087 5.087 0 000-10.175z";
const DEEPSEEK: &str = "M23.748 4.482c-.254-.124-.364.113-.512.234-.051.039-.094.09-.137.136-.372.397-.806.657-1.373.626-.829-.046-1.537.214-2.163.848-.133-.782-.575-1.248-1.247-1.548-.352-.156-.708-.311-.955-.65-.172-.241-.219-.51-.305-.774-.055-.16-.11-.323-.293-.35-.2-.031-.278.136-.356.276-.313.572-.434 1.202-.422 1.84.027 1.436.633 2.58 1.838 3.393.137.093.172.187.129.323-.082.28-.18.552-.266.833-.055.179-.137.217-.329.14a5.526 5.526 0 01-1.736-1.18c-.857-.828-1.631-1.742-2.597-2.458a11.365 11.365 0 00-.689-.471c-.985-.957.13-1.743.388-1.836.27-.098.093-.432-.779-.428-.872.004-1.67.295-2.687.684a3.055 3.055 0 01-.465.137 9.597 9.597 0 00-2.883-.102c-1.885.21-3.39 1.102-4.497 2.623C.082 8.606-.231 10.684.152 12.85c.403 2.284 1.569 4.175 3.36 5.653 1.858 1.533 3.997 2.284 6.438 2.14 1.482-.085 3.133-.284 4.994-1.86.47.234.962.327 1.78.397.63.059 1.236-.03 1.705-.128.735-.156.684-.837.419-.961-2.155-1.004-1.682-.595-2.113-.926 1.096-1.296 2.746-2.642 3.392-7.003.05-.347.007-.565 0-.845-.004-.17.035-.237.23-.256a4.173 4.173 0 001.545-.475c1.396-.763 1.96-2.015 2.093-3.517.02-.23-.004-.467-.247-.588zM11.581 18c-2.089-1.642-3.102-2.183-3.52-2.16-.392.024-.321.471-.235.763.09.288.207.486.371.739.114.167.192.416-.113.603-.673.416-1.842-.14-1.897-.167-1.361-.802-2.5-1.86-3.301-3.307-.774-1.393-1.224-2.887-1.298-4.482-.02-.386.093-.522.477-.592a4.696 4.696 0 011.529-.039c2.132.312 3.946 1.265 5.468 2.774.868.86 1.525 1.887 2.202 2.891.72 1.066 1.494 2.082 2.48 2.914.348.292.625.514.891.677-.802.09-2.14.11-3.054-.614zm1-6.44a.306.306 0 01.415-.287.302.302 0 01.2.288.306.306 0 01-.31.307.303.303 0 01-.304-.308zm3.11 1.596c-.2.081-.399.151-.59.16a1.245 1.245 0 01-.798-.254c-.274-.23-.47-.358-.552-.758a1.73 1.73 0 01.016-.588c.07-.327-.008-.537-.239-.727-.187-.156-.426-.199-.688-.199a.559.559 0 01-.254-.078c-.11-.054-.2-.19-.114-.358.028-.054.16-.186.192-.21.356-.202.767-.136 1.146.016.352.144.618.408 1.001.782.391.451.462.576.685.914.176.265.336.537.445.848.067.195-.019.354-.25.452z";
const KIMI: &str = "M21.846 0a1.923 1.923 0 110 3.846H20.15a.226.226 0 01-.227-.226V1.923C19.923.861 20.784 0 21.846 0z M11.065 11.199l7.257-7.2c.137-.136.06-.41-.116-.41H14.3a.164.164 0 00-.117.051l-7.82 7.756c-.122.12-.302.013-.302-.179V3.82c0-.127-.083-.23-.185-.23H3.186c-.103 0-.186.103-.186.23V19.77c0 .128.083.23.186.23h2.69c.103 0 .186-.102.186-.23v-3.25c0-.069.025-.135.069-.178l2.424-2.406a.158.158 0 01.205-.023l6.484 4.772a7.677 7.677 0 003.453 1.283c.108.012.2-.095.2-.23v-3.06c0-.117-.07-.212-.164-.227a5.028 5.028 0 01-2.027-.807l-5.613-4.064c-.117-.078-.132-.279-.028-.381z";
const ZAI: &str = "M12.105 2L9.927 4.953H.653L2.83 2h9.276zM23.254 19.048L21.078 22h-9.242l2.174-2.952h9.244zM24 2L9.264 22H0L14.736 2H24z";

/// 로고 고유색 (None이면 테마 색으로 칠함: OpenAI는 흑백 로고). Google의 여러 색 로고는 작은 마스크에서 파랑 한 색으로
pub fn brand_color(id: ProviderId) -> Option<(u8, u8, u8)> {
    match id {
        ProviderId::Claude => Some((0xD9, 0x77, 0x57)),
        ProviderId::Codex => None,
        ProviderId::Antigravity => Some((0x42, 0x85, 0xF4)),
        ProviderId::Copilot => None,
        ProviderId::Cursor => None,
        ProviderId::Grok => None,
        ProviderId::Gemini => Some((0x42, 0x85, 0xF4)),
        ProviderId::Windsurf | ProviderId::JetBrains => None,
        ProviderId::Kiro => Some((0x90, 0x46, 0xFF)),
        ProviderId::OpenRouter | ProviderId::Kimi | ProviderId::Zai => None,
        ProviderId::DeepSeek => Some((0x4D, 0x6B, 0xFE)),
    }
}

/// 그린 로고 마스크. 위젯을 다시 그릴 때마다 같은 크기를 다시 그리지 않게 (크기를 바꾸는 동안에도 몇 개만 둠)
static RENDERED: Mutex<Vec<Rendered>> = Mutex::new(Vec::new());
/// (공급자, 크기)와 알파 마스크
type Rendered = ((ProviderId, u32), Vec<u8>);
const RENDERED_MAX: usize = 12;

/// 로고 → 알파 마스크 (size x size). 24x24 viewBox 기준.
pub fn render(id: ProviderId, size: u32) -> Vec<u8> {
    if let Some(mask) = RENDERED.lock().ok().and_then(|kept| kept.iter().find(|(key, _)| *key == (id, size)).map(|(_, mask)| mask.clone())) {
        return mask;
    }
    let mask = logo(id, size, Transform::identity());
    if let Ok(mut kept) = RENDERED.lock() {
        if kept.len() >= RENDERED_MAX {
            kept.remove(0);
        }
        kept.push(((id, size), mask.clone()));
    }
    mask
}

fn logo(id: ProviderId, size: u32, turned: Transform) -> Vec<u8> {
    let d = match id {
        ProviderId::Claude => CLAUDE,
        ProviderId::Codex => OPENAI,
        ProviderId::Antigravity => ANTIGRAVITY,
        ProviderId::Copilot => COPILOT,
        ProviderId::Cursor => CURSOR,
        ProviderId::Grok => GROK,
        ProviderId::Gemini => GEMINI,
        ProviderId::Windsurf => WINDSURF,
        ProviderId::JetBrains => JETBRAINS,
        ProviderId::Kiro => KIRO,
        ProviderId::OpenRouter => OPENROUTER,
        ProviderId::DeepSeek => DEEPSEEK,
        ProviderId::Kimi => KIMI,
        ProviderId::Zai => ZAI,
    };
    let mut c = Canvas::new(size, 24.0);
    if let Some(path) = parse_svg_path(d) {
        let s = size as f32 / 24.0;
        // Antigravity 그림은 24칸을 다 채우지 않아서, 다른 로고와 같은 크기로 보이게 가운데를 두고 키움
        let k = if id == ProviderId::Antigravity { 1.15 } else { 1.0 };
        let full = Transform::from_translate(-12.0, -12.0).post_scale(k, k).post_translate(12.0, 12.0);
        c.fill_path(&path, true, full.post_concat(turned).post_scale(s, s));
    }
    c.alpha()
}

/// 로고가 톱니바퀴(설정)로 바뀌는 한 장면 (`t` 0..1) → 로고와 톱니바퀴의 알파 마스크. 로고가 돌며 작아지고 톱니바퀴가 돌며 커짐
pub fn gear_turn(id: ProviderId, size: u32, t: f32) -> [Vec<u8>; 2] {
    let e = t * t * (3.0 - 2.0 * t);
    let turned = |degrees: f32, k: f32| Transform::from_translate(-12.0, -12.0).post_rotate(degrees).post_scale(k, k).post_translate(12.0, 12.0);
    let faded = |mask: Vec<u8>, alpha: f32| mask.into_iter().map(|a| (a as f32 * alpha.clamp(0.0, 1.0)).round() as u8).collect();
    [faded(logo(id, size, turned(70.0 * e, 1.0 - 0.45 * e)), 1.0 - 1.5 * e), faded(gear(size, turned(70.0 * (e - 1.0), 0.55 + 0.45 * e)), 1.3 * e)]
}

/// 톱니바퀴 → 알파 마스크 (size x size). 24x24 기준
fn gear(size: u32, turned: Transform) -> Vec<u8> {
    let mut c = Canvas::new(size, 24.0);
    let mut teeth = PathBuilder::new();
    for tooth in 0..8 {
        for (radius, degrees) in [(8.0f32, -15.0f32), (11.0, -10.0), (11.0, 10.0), (8.0, 15.0)] {
            let (sin, cos) = (tooth as f32 * 45.0 + degrees).to_radians().sin_cos();
            let (x, y) = (12.0 + radius * sin, 12.0 - radius * cos);
            if teeth.is_empty() { teeth.move_to(x, y) } else { teeth.line_to(x, y) }
        }
    }
    teeth.close();
    let s = turned.post_scale(size as f32 / 24.0, size as f32 / 24.0);
    if let (Some(teeth), Some(hole)) = (teeth.finish(), PathBuilder::from_circle(12.0, 12.0, 3.8)) {
        c.fill_path(&teeth, true, s);
        c.fill_path(&hole, false, s);
    }
    c.alpha()
}

// ------------------------------------------------------------------ SVG path

struct Lexer<'a> {
    s: &'a [u8],
    i: usize,
}

impl Lexer<'_> {
    fn skip(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b',' | b'\n' | b'\r' | b'\t') {
            self.i += 1;
        }
    }
    fn command(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() && c != b'e' && c != b'E' {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }
    fn has_number(&mut self) -> bool {
        self.skip();
        matches!(self.s.get(self.i), Some(c) if c.is_ascii_digit() || *c == b'-' || *c == b'+' || *c == b'.')
    }
    fn number(&mut self) -> Option<f32> {
        self.skip();
        let start = self.i;
        if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
            self.i += 1;
        }
        let mut dot = false;
        while let Some(&c) = self.s.get(self.i) {
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !dot {
                dot = true;
                self.i += 1;
            } else {
                break;
            }
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
                self.i += 1;
            }
            while matches!(self.s.get(self.i), Some(c) if c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok()
    }
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = *self.s.get(self.i)?;
        self.i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }
}

/// SVG path d 문자열 → tiny-skia Path. M/L/H/V/C/S/Q/T/A/Z (상대/절대) 지원.
pub fn parse_svg_path(d: &str) -> Option<Path> {
    let mut lx = Lexer { s: d.as_bytes(), i: 0 };
    let mut pb = PathBuilder::new();
    let (mut x, mut y, mut sx, mut sy) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut last_ctrl: Option<(f32, f32)> = None;
    let mut cmd = lx.command()?;
    loop {
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
        let mut ctrl = None;
        match cmd.to_ascii_uppercase() {
            b'M' => {
                x = ox + lx.number()?;
                y = oy + lx.number()?;
                pb.move_to(x, y);
                (sx, sy) = (x, y);
                cmd = if rel { b'l' } else { b'L' }; // 이어지는 좌표는 선
            }
            b'L' => {
                x = ox + lx.number()?;
                y = oy + lx.number()?;
                pb.line_to(x, y);
            }
            b'H' => {
                x = if rel { x } else { 0.0 } + lx.number()?;
                pb.line_to(x, y);
            }
            b'V' => {
                y = if rel { y } else { 0.0 } + lx.number()?;
                pb.line_to(x, y);
            }
            b'C' => {
                let (x1, y1) = (ox + lx.number()?, oy + lx.number()?);
                let (x2, y2) = (ox + lx.number()?, oy + lx.number()?);
                (x, y) = (ox + lx.number()?, oy + lx.number()?);
                pb.cubic_to(x1, y1, x2, y2, x, y);
                ctrl = Some((x2, y2));
            }
            b'S' => {
                let (x1, y1) = last_ctrl.map(|(cx, cy)| (2.0 * x - cx, 2.0 * y - cy)).unwrap_or((x, y));
                let (x2, y2) = (ox + lx.number()?, oy + lx.number()?);
                (x, y) = (ox + lx.number()?, oy + lx.number()?);
                pb.cubic_to(x1, y1, x2, y2, x, y);
                ctrl = Some((x2, y2));
            }
            b'Q' => {
                let (x1, y1) = (ox + lx.number()?, oy + lx.number()?);
                (x, y) = (ox + lx.number()?, oy + lx.number()?);
                pb.quad_to(x1, y1, x, y);
                ctrl = Some((x1, y1));
            }
            b'T' => {
                let (x1, y1) = last_ctrl.map(|(cx, cy)| (2.0 * x - cx, 2.0 * y - cy)).unwrap_or((x, y));
                (x, y) = (ox + lx.number()?, oy + lx.number()?);
                pb.quad_to(x1, y1, x, y);
                ctrl = Some((x1, y1));
            }
            b'A' => {
                let (rx, ry, rot) = (lx.number()?, lx.number()?, lx.number()?);
                let (large, sweep) = (lx.flag()?, lx.flag()?);
                let (x2, y2) = (ox + lx.number()?, oy + lx.number()?);
                arc_to(&mut pb, (x, y), rx, ry, rot, large, sweep, (x2, y2));
                (x, y) = (x2, y2);
            }
            b'Z' => {
                pb.close();
                (x, y) = (sx, sy);
            }
            _ => return None,
        }
        last_ctrl = ctrl;
        if cmd.to_ascii_uppercase() != b'Z' && lx.has_number() {
            continue; // 같은 명령 반복
        }
        match lx.command() {
            Some(c) => cmd = c,
            None => break,
        }
    }
    pb.finish()
}

/// SVG 원호 → 3차 베지어 (SVG 1.1 부록 F.6.5)
#[allow(clippy::too_many_arguments)]
fn arc_to(pb: &mut PathBuilder, (x1, y1): (f32, f32), rx: f32, ry: f32, rot: f32, large: bool, sweep: bool, (x2, y2): (f32, f32)) {
    if (x1 - x2).abs() < 1e-6 && (y1 - y2).abs() < 1e-6 {
        return;
    }
    let (mut rx, mut ry) = (rx.abs() as f64, ry.abs() as f64);
    if rx == 0.0 || ry == 0.0 {
        pb.line_to(x2, y2);
        return;
    }
    let (x1, y1, x2, y2) = (x1 as f64, y1 as f64, x2 as f64, y2 as f64);
    let (sin, cos) = (rot as f64).to_radians().sin_cos();
    let (dx2, dy2) = ((x1 - x2) / 2.0, (y1 - y2) / 2.0);
    let x1p = cos * dx2 + sin * dy2;
    let y1p = -sin * dx2 + cos * dy2;
    let lambda = x1p * x1p / (rx * rx) + y1p * y1p / (ry * ry);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut coef = (num / den).max(0.0).sqrt();
    if large == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let cx = cos * cxp - sin * cyp + (x1 + x2) / 2.0;
    let cy = sin * cxp + cos * cyp + (y1 + y2) / 2.0;
    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    let (ux, uy) = ((x1p - cxp) / rx, (y1p - cyp) / ry);
    let (vx, vy) = ((-x1p - cxp) / rx, (-y1p - cyp) / ry);
    let theta1 = angle(1.0, 0.0, ux, uy);
    let mut dtheta = angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= std::f64::consts::TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += std::f64::consts::TAU;
    }
    let segs = (dtheta.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0) as usize;
    let delta = dtheta / segs as f64;
    let k = 4.0 / 3.0 * (delta / 4.0).tan();
    let map = |ux: f64, uy: f64| {
        ((cx + rx * ux * cos - ry * uy * sin) as f32, (cy + rx * ux * sin + ry * uy * cos) as f32)
    };
    let mut a1 = theta1;
    for _ in 0..segs {
        let a2 = a1 + delta;
        let (s1, c1) = a1.sin_cos();
        let (s2, c2) = a2.sin_cos();
        let p1 = map(c1 - k * s1, s1 + k * c1);
        let p2 = map(c2 + k * s2, s2 - k * c2);
        let p3 = map(c2, s2);
        pb.cubic_to(p1.0, p1.1, p2.0, p2.1, p3.0, p3.1);
        a1 = a2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logos_parse_and_render() {
        for id in [ProviderId::Claude, ProviderId::Codex, ProviderId::Antigravity, ProviderId::Copilot, ProviderId::Cursor, ProviderId::Grok, ProviderId::Gemini, ProviderId::Windsurf, ProviderId::JetBrains, ProviderId::Kiro, ProviderId::OpenRouter, ProviderId::DeepSeek, ProviderId::Kimi, ProviderId::Zai] {
            let a = render(id, 32);
            let filled = a.iter().filter(|&&v| v > 128).count();
            assert!(filled > 150 && filled < 32 * 32 - 100, "{id:?}: {filled}");
        }
        let [logo, gear] = gear_turn(ProviderId::Codex, 32, 0.0);
        assert!(logo == render(ProviderId::Codex, 32) && gear.iter().all(|&a| a == 0));
        let [logo, gear] = gear_turn(ProviderId::Codex, 32, 1.0);
        assert!(logo.iter().all(|&a| a == 0) && gear.iter().filter(|&&a| a > 128).count() > 150);
        let p = parse_svg_path(OPENAI).unwrap();
        let b = p.bounds();
        assert!(b.left() > -1.0 && b.right() < 25.0 && b.top() > -1.0 && b.bottom() < 25.0, "{b:?}");
    }

    #[test]
    fn brand_colors_cover_every_provider() {
        assert_eq!(brand_color(ProviderId::Claude), Some((0xD9, 0x77, 0x57)));
        assert_eq!(brand_color(ProviderId::Codex), None);
        assert_eq!(brand_color(ProviderId::Antigravity), Some((0x42, 0x85, 0xF4)));
        assert_eq!(brand_color(ProviderId::Copilot), None);
        assert_eq!(brand_color(ProviderId::Cursor), None);
        assert_eq!(brand_color(ProviderId::Grok), None);
        assert_eq!(brand_color(ProviderId::Gemini), Some((0x42, 0x85, 0xF4)));
        assert_eq!(brand_color(ProviderId::Windsurf), None);
        assert_eq!(brand_color(ProviderId::JetBrains), None);
        assert_eq!(brand_color(ProviderId::Kiro), Some((0x90, 0x46, 0xFF)));
        assert_eq!(brand_color(ProviderId::OpenRouter), None);
        assert_eq!(brand_color(ProviderId::DeepSeek), Some((0x4D, 0x6B, 0xFE)));
        assert_eq!(brand_color(ProviderId::Kimi), None);
        assert_eq!(brand_color(ProviderId::Zai), None);
    }
}
