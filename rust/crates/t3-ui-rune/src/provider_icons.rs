//! Provider and model brand marks, path for path from the web client: `Icons.tsx`, the provider
//! packages' `icon`s and `providerClients.ts`, as `ProviderInstanceIcon` draws them.
//!
//! A logo the web shows in one fixed colour in both appearances (Claude, Kiro, Muse, Antigravity)
//! keeps its colours. A logo that turns black or white with the theme (OpenAI, Grok Build, xAI,
//! Devin, OpenCode, Pi, fx, ...) draws in the colour its element is given.

use rune::{Color, El, Icon, el, icon, text};
use t3_client_runtime::wire::ProviderSummary;

use crate::icons;
use crate::theme::{Palette, srgb};

/// Claude's burst (`ClaudeAI`), always in Anthropic's clay `#d97757`.
pub static CLAUDE: Icon = Icon::svg(
    "t3-brand-claude",
    r##"<svg viewBox="0 0 256 257"><path d="m50.228 170.321 50.357-28.257.843-2.463-.843-1.361h-2.462l-8.426-.518-28.775-.778-24.952-1.037-24.175-1.296-6.092-1.297L0 125.796l.583-3.759 5.12-3.434 7.324.648 16.202 1.101 24.304 1.685 17.629 1.037 26.118 2.722h4.148l.583-1.685-1.426-1.037-1.101-1.037-25.147-17.045-27.22-18.017-14.258-10.37-7.713-5.25-3.888-4.925-1.685-10.758 7-7.713 9.397.649 2.398.648 9.527 7.323 20.35 15.75L94.817 91.9l3.889 3.24 1.555-1.102.195-.777-1.75-2.917-14.453-26.118-15.425-26.572-6.87-11.018-1.814-6.61c-.648-2.723-1.102-4.991-1.102-7.778l7.972-10.823L71.42 0 82.05 1.426l4.472 3.888 6.61 15.101 10.694 23.786 16.591 32.34 4.861 9.592 2.592 8.879.973 2.722h1.685v-1.556l1.36-18.211 2.528-22.36 2.463-28.776.843-8.1 4.018-9.722 7.971-5.25 6.222 2.981 5.12 7.324-.713 4.73-3.046 19.768-5.962 30.98-3.889 20.739h2.268l2.593-2.593 10.499-13.934 17.628-22.036 7.778-8.749 9.073-9.657 5.833-4.601h11.018l8.1 12.055-3.628 12.443-11.342 14.388-9.398 12.184-13.48 18.147-8.426 14.518.778 1.166 2.01-.194 30.46-6.481 16.462-2.982 19.637-3.37 8.88 4.148.971 4.213-3.5 8.62-20.998 5.184-24.628 4.926-36.682 8.685-.454.324.519.648 16.526 1.555 7.065.389h17.304l32.21 2.398 8.426 5.574 5.055 6.805-.843 5.184-12.962 6.611-17.498-4.148-40.83-9.721-14-3.5h-1.944v1.167l11.666 11.406 21.387 19.314 26.767 24.887 1.36 6.157-3.434 4.86-3.63-.518-23.526-17.693-9.073-7.972-20.545-17.304h-1.36v1.814l4.73 6.935 25.017 37.59 1.296 11.536-1.814 3.76-6.481 2.268-7.13-1.297-14.647-20.544-15.1-23.138-12.185-20.739-1.49.843-7.194 77.448-3.37 3.953-7.778 2.981-6.48-4.925-3.436-7.972 3.435-15.749 4.148-20.544 3.37-16.333 3.046-20.285 1.815-6.74-.13-.454-1.49.194-15.295 20.999-23.267 31.433-18.406 19.702-4.407 1.75-7.648-3.954.713-7.064 4.277-6.286 25.47-32.405 15.36-20.092 9.917-11.6-.065-1.686h-.583L44.07 198.125l-12.055 1.555-5.185-4.86.648-7.972 2.463-2.593 20.35-13.999-.064.065Z" fill="#d97757"/></svg>"##,
);

/// OpenAI's blossom (`OpenAI`), for Codex and GPT models.
pub static OPENAI: Icon = Icon::svg(
    "t3-brand-openai",
    r#"<svg viewBox="100 100 411 411"><path d="M252.794 108.802C289.191 99.0484 326.265 110.305 351.148 135.135C385.113 126.072 422.85 134.862 449.492 161.505C476.136 188.149 484.925 225.888 475.862 259.85V259.854C500.696 284.735 511.95 321.81 502.198 358.207C492.447 394.602 464.161 421.084 430.215 430.217C421.083 464.162 394.603 492.448 358.206 502.199C321.812 511.951 284.734 500.693 259.852 475.864C225.887 484.927 188.15 476.137 161.507 449.495C134.864 422.851 126.073 385.111 135.136 351.149C110.304 326.266 99.0496 289.192 108.801 252.795C118.552 216.4 146.84 189.918 180.784 180.785C189.917 146.841 216.396 118.553 252.794 108.802ZM374.292 407.145C374.292 411.271 372.092 415.086 368.517 417.148L283.723 466.102C302.487 480.585 327.555 486.459 352.217 479.852C386.997 470.532 410.068 439.312 410.555 405.006V317.717C410.555 315.08 409.125 312.621 406.843 311.303L374.292 292.509V407.145ZM251.868 415.897C248.296 417.959 243.893 417.959 240.317 415.897L155.526 366.942C152.366 390.436 159.811 415.08 177.866 433.136H177.863C203.325 458.594 241.896 462.962 271.85 446.232L347.449 402.586C349.735 401.268 351.148 398.8 351.148 396.163V358.579L251.868 415.897ZM368.602 220.628C366.319 219.309 363.474 219.318 361.191 220.637L328.641 239.431L427.921 296.749C431.496 298.811 433.697 302.627 433.697 306.752V404.661C455.622 395.654 473.244 376.881 479.851 352.218C489.169 317.442 473.668 281.85 444.201 264.274L368.602 220.628ZM177.303 206.34C155.377 215.348 137.756 234.122 131.148 258.783C121.832 293.561 137.331 329.153 166.799 346.727L242.398 390.373C244.68 391.692 247.525 391.684 249.807 390.366L282.357 371.572L183.078 314.253C179.504 312.189 177.303 308.375 177.303 304.251V206.34ZM259.849 279.145V331.858L305.5 358.213L351.15 331.858V279.145L305.5 252.789L259.849 279.145ZM327.276 144.9C308.512 130.418 283.445 124.543 258.782 131.15C224.002 140.471 200.931 171.691 200.445 205.995V293.286C200.445 295.923 201.875 298.381 204.158 299.7L236.707 318.493V203.856C236.707 199.731 238.909 195.916 242.483 193.853L327.276 144.9ZM433.137 177.867C407.675 152.407 369.103 148.038 339.149 164.769L263.55 208.415C261.265 209.734 259.852 212.202 259.852 214.838V252.423L359.132 195.105C362.703 193.041 367.108 193.041 370.682 195.105L455.473 244.06C458.635 220.567 451.189 195.922 433.135 177.867H433.137Z" fill="currentColor" fill-rule="evenodd" clip-rule="evenodd"/></svg>"#,
);

/// Anthropic's wordmark `A` (`AnthropicIcon`), for the Anthropic text generator.
pub static ANTHROPIC: Icon = Icon::svg(
    "t3-brand-anthropic",
    r#"<svg viewBox="0 0 24 24"><path d="M17.3041 3.541h-3.6718l6.696 16.918H24Zm-10.6082 0L0 20.459h3.7442l1.3693-3.5527h7.0052l1.3693 3.5528h3.7442L10.5363 3.5409Zm-.3712 10.2232 2.2914-5.9456 2.2914 5.9456Z" fill="currentColor"/></svg>"#,
);

/// Antigravity's arch, for Antigravity and Gemini models. The web draws a 128px PNG; this is
/// its silhouette traced to a path, with the crown's warm sweep over the blue body.
pub static ANTIGRAVITY: Icon = Icon::svg(
    "t3-brand-antigravity",
    r##"<svg viewBox="0 0 128 128"><defs><linearGradient id="t3-antigravity-crown" x1="40" y1="0" x2="90" y2="0" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#7fbf5f"/><stop offset="0.25" stop-color="#c3ab3c"/><stop offset="0.5" stop-color="#e9802f"/><stop offset="0.75" stop-color="#ee5e3b"/><stop offset="1" stop-color="#e2554f"/></linearGradient><radialGradient id="t3-antigravity-body" cx="64" cy="120" r="104" gradientUnits="userSpaceOnUse"><stop offset="0.5" stop-color="#3b89fb"/><stop offset="1" stop-color="#3b89fb" stop-opacity="0"/></radialGradient></defs><path d="M61.5 5.4 55.5 7 50.5 10 45.2 15.5 41.3 21.5 34.4 38.5 23.7 75.5 17.8 91.5 10.9 104.5 1.4 116.5 0.4 118.5 0.4 120.5 2.5 122.7 7.5 122.7 10.5 121.7 17.5 116.6 22.7 111.5 27.7 105.5 33.8 96.5 41.3 83.5 46.5 76.8 50.5 73.1 55.5 70.2 59.5 69.2 64.5 68.8 72.5 70.1 76.5 72.1 79.5 74.5 84.9 80.5 96.3 99.5 101.2 106.5 106.2 112.5 110.5 116.5 118.5 121.9 121.5 122.8 125.5 122.8 127.7 120.5 127.5 117.6 125.8 114.5 117.1 104.5 110.2 91.5 104.3 75.5 93.8 38.5 86.9 21.5 83.8 16.5 80.5 12.6 75.5 8.4 70.5 6.2 65.5 5.3Z" fill="url(#t3-antigravity-crown)"/><path d="M61.5 5.4 55.5 7 50.5 10 45.2 15.5 41.3 21.5 34.4 38.5 23.7 75.5 17.8 91.5 10.9 104.5 1.4 116.5 0.4 118.5 0.4 120.5 2.5 122.7 7.5 122.7 10.5 121.7 17.5 116.6 22.7 111.5 27.7 105.5 33.8 96.5 41.3 83.5 46.5 76.8 50.5 73.1 55.5 70.2 59.5 69.2 64.5 68.8 72.5 70.1 76.5 72.1 79.5 74.5 84.9 80.5 96.3 99.5 101.2 106.5 106.2 112.5 110.5 116.5 118.5 121.9 121.5 122.8 125.5 122.8 127.7 120.5 127.5 117.6 125.8 114.5 117.1 104.5 110.2 91.5 104.3 75.5 93.8 38.5 86.9 21.5 83.8 16.5 80.5 12.6 75.5 8.4 70.5 6.2 65.5 5.3Z" fill="url(#t3-antigravity-body)"/></svg>"##,
);

/// The cube of the `cursor` driver (`cursorClient.icon`), which T3 Code labels Grok Build.
pub static CURSOR: Icon = Icon::svg(
    "t3-brand-cursor",
    r#"<svg viewBox="0 0 466.73 532.09"><path d="M457.43,125.94L244.42,2.96c-6.84-3.95-15.28-3.95-22.12,0L9.3,125.94c-5.75,3.32-9.3,9.46-9.3,16.11v247.99c0,6.65,3.55,12.79,9.3,16.11l213.01,122.98c6.84,3.95,15.28,3.95,22.12,0l213.01-122.98c5.75-3.32,9.3-9.46,9.3-16.11v-247.99c0-6.65-3.55-12.79-9.3-16.11h-.01ZM444.05,151.99l-205.63,356.16c-1.39,2.4-5.06,1.42-5.06-1.36v-233.21c0-4.66-2.49-8.97-6.53-11.31L24.87,145.67c-2.4-1.39-1.42-5.06,1.36-5.06h411.26c5.84,0,9.49,6.33,6.57,11.39h-.01Z" fill="currentColor"/></svg>"#,
);

/// xAI's mark (`xaiIcon`), for Grok models and the `grok` driver.
pub static XAI: Icon = Icon::svg(
    "t3-brand-xai",
    r#"<svg viewBox="0 0 24 24"><path d="M9.26905 15.284L17.2479 9.36086C17.6391 9.07047 18.1981 9.18374 18.3845 9.63478C19.3655 12.0135 18.9272 14.8721 16.9755 16.8349C15.0238 18.7976 12.3082 19.228 9.8261 18.2477L7.1146 19.5102C11.0037 22.1834 15.7263 21.5223 18.6774 18.5525C21.0182 16.1985 21.7432 12.9897 21.0653 10.0961L21.0714 10.1023C20.0884 5.85143 21.3131 4.15233 23.8218 0.677913C23.8812 0.595532 23.9406 0.513151 24 0.428711L20.6987 3.74866V3.73836L9.267 15.2861" fill="currentColor"/><path d="M7.62249 16.7237C4.83113 14.0422 5.3124 9.89222 7.69417 7.49905C9.45541 5.72786 12.341 5.00497 14.86 6.06768L17.5653 4.81138C17.0779 4.45714 16.4533 4.07613 15.7365 3.80839C12.4966 2.46764 8.6178 3.13492 5.98413 5.78141C3.45081 8.32904 2.65415 12.2463 4.02219 15.5889C5.04412 18.0871 3.36889 19.8541 1.68137 21.6377C1.08337 22.2699 0.483318 22.9022 0 23.5716L7.62045 16.7257" fill="currentColor"/></svg>"#,
);

/// Cognition's Devin mark (`DevinIcon`), for Devin and SWE models.
pub static DEVIN: Icon = Icon::svg(
    "t3-brand-devin",
    r#"<svg viewBox="208 162 608 700"><path d="M419.864 446.137v.055a75.968 75.968 0 0 1 37.923-10.178h.975l1.381.027c.92.026 1.814.053 2.736.135l.677.054c10.943.812 21.344 3.898 31.042 9.232a98.315 98.315 0 0 1 2.87 1.65c.732.461 1.463.92 2.222 1.409l.705.46c5.985 4.033 11.375 8.933 16.142 14.672.65.784 1.273 1.57 2.032 2.57l.38.49c.487.649.974 1.324 1.435 2.002l.839 1.218c.38.568.732 1.136 1.084 1.706.297.487.595.974.895 1.462l.513.866c6.663 11.505 10.185 24.661 10.185 37.98h-.027c0 13.346-3.52 26.475-10.185 37.98l-1.164 1.977c-.488.784-.976 1.543-1.463 2.3l-.38.57c-6.175 9.069-14.03 16.512-23.538 22.251a92.658 92.658 0 0 1-2.872 1.652c-.757.434-1.543.812-2.329 1.218l-.757.38c-6.501 3.166-13.436 5.386-20.777 6.632-1.003.161-2.005.298-3.007.434l-.839.107c-.813.082-1.624.163-2.465.243-.488.027-.975.082-1.463.109-.677.054-1.327.082-2.004.082-.569 0-1.137.027-1.707.054h-1.084c-13.3 0-26.409-3.52-37.947-10.18l-70.319-40.552-140.69 81.321-.054 162.29 140.69 81.186 140.744-81.212v-81.186a75.862 75.862 0 0 1 10.184-37.98l1.166-1.977c.486-.784.975-1.543 1.463-2.3l.378-.57c6.176-9.068 14.031-16.512 23.538-22.25.95-.57 1.897-1.112 2.872-1.653a94.206 94.206 0 0 1 2.33-1.218l.758-.38c6.501-3.166 13.436-5.386 20.776-6.631 1.002-.162 2.004-.298 3.006-.434l.84-.107c.812-.082 1.626-.164 2.492-.244l1.436-.109a24.665 24.665 0 0 1 2.004-.081c.57 0 1.138-.027 1.706-.055h1.084a76 76 0 0 1 37.95 10.18l70.344 40.552 140.744-81.212-.055-162.345-140.662-81.212-70.344 40.66-.055-.11c-11.566 6.66-24.65 10.098-38.03 10.18h-.894l-1.409-.027a46.006 46.006 0 0 1-2.736-.136l-.677-.053c-10.943-.813-21.344-3.9-31.042-9.232a94.602 94.602 0 0 1-2.87-1.652c-.759-.46-1.49-.948-2.222-1.407l-.704-.46c-5.986-4.033-11.376-8.933-16.143-14.672a71.73 71.73 0 0 1-2.031-2.573l-.38-.486a53.355 53.355 0 0 1-1.436-2.005l-.84-1.218a63.078 63.078 0 0 1-1.082-1.705c-.3-.486-.625-.974-.923-1.488l-.486-.84c-6.664-11.506-10.185-24.66-10.185-37.98h-.027v-81.159L350.09 162.38l-.678-.379-140.69 81.321-.054 162.29 140.69 81.187 70.371-40.607.136-.055Z" fill="currentColor"/></svg>"#,
);

/// OpenCode's frame (`openCodeClient.icon`). The web paints the inner block a fixed grey per
/// appearance; here it is the ink at 25%, which lands on both greys over their canvases.
pub static OPENCODE: Icon = Icon::svg(
    "t3-brand-opencode",
    r#"<svg viewBox="0 0 32 40"><path d="M24 32H8V16H24V32Z" fill="currentColor" fill-opacity="0.25"/><path d="M24 8H8V32H24V8ZM32 40H0V0H32V40Z" fill="currentColor"/></svg>"#,
);

/// Kiro's ghost on its violet tile (`kiroClient.icon`).
pub static KIRO: Icon = Icon::svg(
    "t3-brand-kiro",
    r##"<svg viewBox="0 0 1200 1200"><path d="M260 0H940A260 260 0 0 1 1200 260V940A260 260 0 0 1 940 1200H260A260 260 0 0 1 0 940V260A260 260 0 0 1 260 0ZM398.554 818.914C316.315 1001.03 491.477 1046.74 620.672 940.156C658.687 1059.66 801.052 970.473 852.234 877.795C964.787 673.567 919.318 465.357 907.64 422.374C827.637 129.443 427.623 128.946 358.8 423.865C342.651 475.544 342.402 534.18 333.458 595.051C328.986 625.86 325.507 645.488 313.83 677.785C306.873 696.424 297.68 712.819 282.773 740.645C259.915 783.881 269.604 867.113 387.87 823.883L399.051 818.914H398.554ZM636.123 549.353C603.328 549.353 598.359 510.097 598.359 486.742C598.359 465.623 602.086 448.977 609.293 438.293C615.504 428.852 624.697 424.131 636.123 424.131C647.555 424.131 657.492 428.852 664.447 438.541C672.398 449.474 676.623 466.12 676.623 486.742C676.623 525.998 661.471 549.353 636.375 549.353H636.123ZM771.24 549.353C738.445 549.353 733.477 510.097 733.477 486.742C733.477 465.623 737.203 448.977 744.41 438.293C750.621 428.852 759.814 424.131 771.24 424.131C782.672 424.131 792.609 428.852 799.564 438.541C807.516 449.474 811.74 466.12 811.74 486.742C811.74 525.998 796.588 549.353 771.492 549.353H771.24Z" fill="#9046FF" fill-rule="evenodd"/><path d="M398.554 818.914C316.315 1001.03 491.477 1046.74 620.672 940.156C658.687 1059.66 801.052 970.473 852.234 877.795C964.787 673.567 919.318 465.357 907.64 422.374C827.637 129.443 427.623 128.946 358.8 423.865C342.651 475.544 342.402 534.18 333.458 595.051C328.986 625.86 325.507 645.488 313.83 677.785C306.873 696.424 297.68 712.819 282.773 740.645C259.915 783.881 269.604 867.113 387.87 823.883L399.051 818.914H398.554Z" fill="#FFFFFF"/><path d="M636.123 549.353C603.328 549.353 598.359 510.097 598.359 486.742C598.359 465.623 602.086 448.977 609.293 438.293C615.504 428.852 624.697 424.131 636.123 424.131C647.555 424.131 657.492 428.852 664.447 438.541C672.398 449.474 676.623 466.12 676.623 486.742C676.623 525.998 661.471 549.353 636.375 549.353H636.123Z" fill="#000000"/><path d="M771.24 549.353C738.445 549.353 733.477 510.097 733.477 486.742C733.477 465.623 737.203 448.977 744.41 438.293C750.621 428.852 759.814 424.131 771.24 424.131C782.672 424.131 792.609 428.852 799.564 438.541C807.516 449.474 811.74 466.12 811.74 486.742C811.74 525.998 796.588 549.353 771.492 549.353H771.24Z" fill="#000000"/></svg>"##,
);

/// Pi's mark (`piClient.icon`).
pub static PI: Icon = Icon::svg(
    "t3-brand-pi",
    r#"<svg viewBox="165.29 165.29 469.43 469.43"><path d="M165.29 165.29H517.36V400H400V517.36H282.65V634.72H165.29ZM282.65 282.65V400H400V282.65Z" fill="currentColor" fill-rule="evenodd" clip-rule="evenodd"/><path d="M517.36 400H634.72V634.72H517.36Z" fill="currentColor"/></svg>"#,
);

/// Muse Code's infinity in Meta blue, with its two gradient strokes (`museClient.icon`).
pub static MUSE: Icon = Icon::svg(
    "t3-brand-muse",
    r##"<svg viewBox="0 0 287.56 191"><defs><linearGradient id="t3-muse-1" x1="61" y1="117" x2="259" y2="127" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#0064e1"/><stop offset="0.4" stop-color="#0064e1"/><stop offset="0.83" stop-color="#0073ee"/><stop offset="1" stop-color="#0082fb"/></linearGradient><linearGradient id="t3-muse-2" x1="45" y1="139" x2="45" y2="66" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#0082fb"/><stop offset="1" stop-color="#0064e0"/></linearGradient></defs><path d="m31.06,125.96c0,10.98 2.41,19.41 5.56,24.51 4.13,6.68 10.29,9.51 16.57,9.51 8.1,0 15.51-2.01 29.79-21.76 11.44-15.83 24.92-38.05 33.99-51.98l15.36-23.6c10.67-16.39 23.02-34.61 37.18-46.96 11.56-10.08 24.03-15.68 36.58-15.68 21.07,0 41.14,12.21 56.5,35.11 16.81,25.08 24.97,56.67 24.97,89.27 0,19.38-3.82,33.62-10.32,44.87-6.28,10.88-18.52,21.75-39.11,21.75l0-31.02c17.63,0 22.03-16.2 22.03-34.74 0-26.42-6.16-55.74-19.73-76.69-9.63-14.86-22.11-23.94-35.84-23.94-14.85,0-26.8,11.2-40.23,31.17-7.14,10.61-14.47,23.54-22.7,38.13l-9.06,16.05c-18.2,32.27-22.81,39.62-31.91,51.75-15.95,21.24-29.57,29.29-47.5,29.29-21.27,0-34.72-9.21-43.05-23.09-6.8-11.31-10.14-26.15-10.14-43.06z" fill="#0081fb"/><path d="m24.49,37.3c14.24-21.95 34.79-37.3 58.36-37.3 13.65,0 27.22,4.04 41.39,15.61 15.5,12.65 32.02,33.48 52.63,67.81l7.39,12.32c17.84,29.72 27.99,45.01 33.93,52.22 7.64,9.26 12.99,12.02 19.94,12.02 17.63,0 22.03-16.2 22.03-34.74l27.4-.86c0,19.38-3.82,33.62-10.32,44.87-6.28,10.88-18.52,21.75-39.11,21.75-12.8,0-24.14-2.78-36.68-14.61-9.64-9.08-20.91-25.21-29.58-39.71l-25.79-43.08c-12.94-21.62-24.81-37.74-31.68-45.04-7.39-7.85-16.89-17.33-32.05-17.33-12.27,0-22.69,8.61-31.41,21.78z" fill="url(#t3-muse-1)"/><path d="m82.35,31.23c-12.27,0-22.69,8.61-31.41,21.78-12.33,18.61-19.88,46.33-19.88,72.95 0,10.98 2.41,19.41 5.56,24.51l-26.48,17.44c-6.8-11.31-10.14-26.15-10.14-43.06 0-30.75 8.44-62.8 24.49-87.55 14.24-21.95 34.79-37.3 58.36-37.3z" fill="url(#t3-muse-2)"/></svg>"##,
);

/// fx's mark (`fxClient.icon`).
pub static FX: Icon = Icon::svg(
    "t3-brand-fx",
    r#"<svg viewBox="166.241 0 155.861 156"><path d="M237.89 0C243.18 0 249.38 1.42 253.03 3.07L255.09 4.01L250.08 18.63L247.68 17.75C244.9 16.72 241.94 15.8 238.49 15.8C234.98 15.8 232.79 16.56 231.08 18.32C229.23 20.23 227.63 23.64 226.23 29.76L226.23 29.76L226.23 29.76L225.14 34.85H241.67L260.43 34.95L260.69 34.95L260.84 35.17L278.85 61.63L296.74 34.95H320.87L291.68 76.74L322.1 119.75H299.33L299.18 119.55L241.14 40.48L239.35 49.4H222.07L205.69 127.21C203.93 135.71 201.19 142.84 196.78 147.87C192.27 153.01 186.2 155.75 178.34 155.75C174.18 155.75 170.75 155.11 167.91 154.11L166.24 153.52V137.18L166.9 137.4L169.53 138.28C172.18 139.16 174.41 139.8 177.14 139.8C178.53 139.8 179.7 139.53 180.73 138.98C181.76 138.43 182.68 137.6 183.52 136.44C185.3 133.99 186.72 130.13 187.9 124.67L203.76 49.4H189.87L191.76 39.44L192.04 39.35L206.82 34.47L208.15 28.64C210.52 18.21 213.77 10.94 218.71 6.32C223.74 1.61 230.13 0 237.89 0ZM273.99 99.08L260.07 120.25H234.54L261 82.02L273.99 99.08Z" fill="currentColor"/></svg>"#,
);

/// OpenRouter's mark (`OpenRouterIcon`), for the OpenRouter text generator.
pub static OPENROUTER: Icon = Icon::svg(
    "t3-brand-openrouter",
    r#"<svg viewBox="0 0 24 24"><path d="M16.778 1.844v1.919q-.569-.026-1.138-.032-.708-.008-1.415.037c-1.93.126-4.023.728-6.149 2.237-2.911 2.066-2.731 1.95-4.14 2.75-.396.223-1.342.574-2.185.798-.841.225-1.753.333-1.751.333v4.229s.768.108 1.61.333c.842.224 1.789.575 2.185.799 1.41.798 1.228.683 4.14 2.75 2.126 1.509 4.22 2.11 6.148 2.236.88.058 1.716.041 2.555.005v1.918l7.222-4.168-7.222-4.17v2.176c-.86.038-1.611.065-2.278.021-1.364-.09-2.417-.357-3.979-1.465-2.244-1.593-2.866-2.027-3.68-2.508.889-.518 1.449-.906 3.822-2.59 1.56-1.109 2.614-1.377 3.978-1.466.667-.044 1.418-.017 2.278.02v2.176L24 6.014Z" fill="currentColor"/></svg>"#,
);

/// Ollama's llama (`OllamaIcon`), for the Ollama text generator.
pub static OLLAMA: Icon = Icon::svg(
    "t3-brand-ollama",
    r#"<svg viewBox="0 0 24 24"><path d="M16.361 10.26a.894.894 0 0 0-.558.47l-.072.148.001.207c0 .193.004.217.059.353.076.193.152.312.291.448.24.238.51.3.872.205a.86.86 0 0 0 .517-.436.752.752 0 0 0 .08-.498c-.064-.453-.33-.782-.724-.897a1.06 1.06 0 0 0-.466 0zm-9.203.005c-.305.096-.533.32-.65.639a1.187 1.187 0 0 0-.06.52c.057.309.31.59.598.667.362.095.632.033.872-.205.14-.136.215-.255.291-.448.055-.136.059-.16.059-.353l.001-.207-.072-.148a.894.894 0 0 0-.565-.472 1.02 1.02 0 0 0-.474.007Zm4.184 2c-.131.071-.223.25-.195.383.031.143.157.288.353.407.105.063.112.072.117.136.004.038-.01.146-.029.243-.02.094-.036.194-.036.222.002.074.07.195.143.253.064.052.076.054.255.059.164.005.198.001.264-.03.169-.082.212-.234.15-.525-.052-.243-.042-.28.087-.355.137-.08.281-.219.324-.314a.365.365 0 0 0-.175-.48.394.394 0 0 0-.181-.033c-.126 0-.207.03-.355.124l-.085.053-.053-.032c-.219-.13-.259-.145-.391-.143a.396.396 0 0 0-.193.032zm.39-2.195c-.373.036-.475.05-.654.086-.291.06-.68.195-.951.328-.94.46-1.589 1.226-1.787 2.114-.04.176-.045.234-.045.53 0 .294.005.357.043.524.264 1.16 1.332 2.017 2.714 2.173.3.033 1.596.033 1.896 0 1.11-.125 2.064-.727 2.493-1.571.114-.226.169-.372.22-.602.039-.167.044-.23.044-.523 0-.297-.005-.355-.045-.531-.288-1.29-1.539-2.304-3.072-2.497a6.873 6.873 0 0 0-.855-.031zm.645.937a3.283 3.283 0 0 1 1.44.514c.223.148.537.458.671.662.166.251.26.508.303.82.02.143.01.251-.043.482-.08.345-.332.705-.672.957a3.115 3.115 0 0 1-.689.348c-.382.122-.632.144-1.525.138-.582-.006-.686-.01-.853-.042-.57-.107-1.022-.334-1.35-.68-.264-.28-.385-.535-.45-.946-.03-.192.025-.509.137-.776.136-.326.488-.73.836-.963.403-.269.934-.46 1.422-.512.187-.02.586-.02.773-.002zm-5.503-11a1.653 1.653 0 0 0-.683.298C5.617.74 5.173 1.666 4.985 2.819c-.07.436-.119 1.04-.119 1.503 0 .544.064 1.24.155 1.721.02.107.031.202.023.208a8.12 8.12 0 0 1-.187.152 5.324 5.324 0 0 0-.949 1.02 5.49 5.49 0 0 0-.94 2.339 6.625 6.625 0 0 0-.023 1.357c.091.78.325 1.438.727 2.04l.13.195-.037.064c-.269.452-.498 1.105-.605 1.732-.084.496-.095.629-.095 1.294 0 .67.009.803.088 1.266.095.555.288 1.143.503 1.534.071.128.243.393.264.407.007.003-.014.067-.046.141a7.405 7.405 0 0 0-.548 1.873c-.062.417-.071.552-.071.991 0 .56.031.832.148 1.279L3.42 24h1.478l-.05-.091c-.297-.552-.325-1.575-.068-2.597.117-.472.25-.819.498-1.296l.148-.29v-.177c0-.165-.003-.184-.057-.293a.915.915 0 0 0-.194-.25 1.74 1.74 0 0 1-.385-.543c-.424-.92-.506-2.286-.208-3.451.124-.486.329-.918.544-1.154a.787.787 0 0 0 .223-.531c0-.195-.07-.355-.224-.522a3.136 3.136 0 0 1-.817-1.729c-.14-.96.114-2.005.69-2.834.563-.814 1.353-1.336 2.237-1.475.199-.033.57-.028.776.01.226.04.367.028.512-.041.179-.085.268-.19.374-.431.093-.215.165-.333.36-.576.234-.29.46-.489.822-.729.413-.27.884-.467 1.352-.561.17-.035.25-.04.569-.04.319 0 .398.005.569.04a4.07 4.07 0 0 1 1.914.997c.117.109.398.457.488.602.034.057.095.177.132.267.105.241.195.346.374.43.14.068.286.082.503.045.343-.058.607-.053.943.016 1.144.23 2.14 1.173 2.581 2.437.385 1.108.276 2.267-.296 3.153-.097.15-.193.27-.333.419-.301.322-.301.722-.001 1.053.493.539.801 1.866.708 3.036-.062.772-.26 1.463-.533 1.854a2.096 2.096 0 0 1-.224.258.916.916 0 0 0-.194.25c-.054.109-.057.128-.057.293v.178l.148.29c.248.476.38.823.498 1.295.253 1.008.231 2.01-.059 2.581a.845.845 0 0 0-.044.098c0 .006.329.009.732.009h.73l.02-.074.036-.134c.019-.076.057-.3.088-.516.029-.217.029-1.016 0-1.258-.11-.875-.295-1.57-.597-2.226-.032-.074-.053-.138-.046-.141.008-.005.057-.074.108-.152.376-.569.607-1.284.724-2.228.031-.26.031-1.378 0-1.628-.083-.645-.182-1.082-.348-1.525a6.083 6.083 0 0 0-.329-.7l-.038-.064.131-.194c.402-.604.636-1.262.727-2.04a6.625 6.625 0 0 0-.024-1.358 5.512 5.512 0 0 0-.939-2.339 5.325 5.325 0 0 0-.95-1.02 8.097 8.097 0 0 1-.186-.152.692.692 0 0 1 .023-.208c.208-1.087.201-2.443-.017-3.503-.19-.924-.535-1.658-.98-2.082-.354-.338-.716-.482-1.15-.455-.996.059-1.8 1.205-2.116 3.01a6.805 6.805 0 0 0-.097.726c0 .036-.007.066-.015.066a.96.96 0 0 1-.149-.078A4.857 4.857 0 0 0 12 3.03c-.832 0-1.687.243-2.456.698a.958.958 0 0 1-.148.078c-.008 0-.015-.03-.015-.066a6.71 6.71 0 0 0-.097-.725C8.997 1.392 8.337.319 7.46.048a2.096 2.096 0 0 0-.585-.041Zm.293 1.402c.248.197.523.759.682 1.388.03.113.06.244.069.292.007.047.026.152.041.233.067.365.098.76.102 1.24l.002.475-.12.175-.118.178h-.278c-.324 0-.646.041-.954.124l-.238.06c-.033.007-.038-.003-.057-.144a8.438 8.438 0 0 1 .016-2.323c.124-.788.413-1.501.696-1.711.067-.05.079-.049.157.013zm9.825-.012c.17.126.358.46.498.888.28.854.36 2.028.212 3.145-.019.14-.024.151-.057.144l-.238-.06a3.693 3.693 0 0 0-.954-.124h-.278l-.119-.178-.119-.175.002-.474c.004-.669.066-1.19.214-1.772.157-.623.434-1.185.68-1.382.078-.062.09-.063.159-.012z" fill="currentColor"/></svg>"#,
);

/// The ACP Registry mark (`ACPRegistryIcon`): what an ACP agent without its own icon shows,
/// such as the dev `Replay` provider.
pub static ACP_REGISTRY: Icon = Icon::svg(
    "t3-brand-acp-registry",
    r#"<svg viewBox="0 0 576 220"><path d="M568.003 115.821L517.278 27.9661C507.183 10.4816 489.084 0.0227367 468.894 0.0227367C448.727 0.0227367 430.674 10.4361 420.556 27.8752L343.251 161.749H242.755C236.23 161.749 230.386 158.384 227.135 152.745C223.861 147.106 223.861 140.376 227.135 134.715L277.861 46.8603C281.112 41.2216 286.955 37.8338 293.481 37.8338C300.006 37.8338 305.827 41.1988 309.101 46.8603L312.125 52.0897C313.353 54.2042 315.604 55.5002 318.036 55.5002C320.469 55.5002 322.743 54.1815 323.948 52.067L337.385 28.5118C338.795 26.0335 338.522 22.9413 336.703 20.7586C325.699 7.57131 309.874 0 293.322 0C292.662 0 292.003 0 291.321 0.0454733C272.04 0.75031 254.76 11.1864 245.074 27.9434L200.215 105.657L155.81 29.1484C145.465 11.2092 126.594 0.0227367 106.608 0.0227367C105.949 0.0227367 105.289 0.0227367 104.607 0.06821C85.3265 0.773047 68.0467 11.2092 58.3608 27.9661L7.65806 115.821C-6.25678 139.899 -0.868187 168.82 21.05 187.759C29.8945 195.422 41.6039 199.628 54.0181 199.628H148.648C151.081 199.628 153.332 198.332 154.56 196.217L168.52 172.026C169.748 169.911 169.748 167.319 168.52 165.205C167.292 163.09 165.041 161.794 162.608 161.794H56.0417C49.5163 161.794 43.6729 158.429 40.4216 152.79C37.1475 147.152 37.1475 140.422 40.4216 134.76L91.1471 46.9057C94.3985 41.2671 100.242 37.8793 106.767 37.8793C113.293 37.8793 119.113 41.2443 122.387 46.9057L194.826 172.526C195.031 172.89 195.258 173.208 195.531 173.526C198.76 178.665 202.83 183.485 207.786 187.782C216.631 195.444 228.34 199.651 240.754 199.651H321.424L315.581 209.769C314.353 211.883 314.353 214.475 315.581 216.59C316.809 218.704 319.059 220 321.492 220H349.436C351.868 220 354.119 218.704 355.347 216.59L364.396 200.901L367.17 196.468C367.17 196.468 367.261 196.331 367.284 196.263L453.274 46.9285C456.525 41.2898 462.369 37.902 468.894 37.902C475.42 37.902 481.263 41.2671 484.514 46.9285L535.24 134.783C538.491 140.422 538.514 147.174 535.24 152.813C531.988 158.452 526.145 161.84 519.62 161.84H418.669C416.236 161.84 413.985 163.136 412.757 165.25L398.774 189.442C397.546 191.556 397.546 194.148 398.774 196.263C400.002 198.377 402.253 199.673 404.686 199.673H518.21C539.81 199.673 559.295 188.237 569.026 169.843C578.053 152.79 577.666 132.623 567.981 115.843L568.003 115.821Z" fill="currentColor"/></svg>"#,
);

/// The dev `Replay` provider: an ACP agent without an icon of its own, which the web shows
/// with the [`ACP_REGISTRY`] mark.
pub use self::ACP_REGISTRY as REPLAY;

/// Names (driver kinds, instance ids, display names) that are a brand all by themselves.
const NAMES: [(&str, &Icon); 26] = [
    ("codex", &OPENAI),
    ("openai", &OPENAI),
    ("claudeagent", &CLAUDE),
    ("claudecode", &CLAUDE),
    ("claude code", &CLAUDE),
    ("anthropic", &ANTHROPIC),
    ("antigravity", &ANTIGRAVITY),
    ("google", &ANTIGRAVITY),
    ("cursor", &CURSOR),
    ("grok build", &CURSOR),
    ("grok-build", &CURSOR),
    ("xai", &XAI),
    ("x-ai", &XAI),
    ("cognition", &DEVIN),
    ("opencode", &OPENCODE),
    ("kiro", &KIRO),
    ("pi", &PI),
    ("muse", &MUSE),
    ("muse code", &MUSE),
    ("fx", &FX),
    ("openrouter", &OPENROUTER),
    ("ollama", &OLLAMA),
    ("acpregistry", &ACP_REGISTRY),
    ("acp", &ACP_REGISTRY),
    ("acp registry", &ACP_REGISTRY),
    ("replay", &REPLAY),
];

/// Leading words of model slugs and names (`claude-opus-5-5`, `GPT-6 Astra`, `o3-mini`), each
/// followed by the end or a separator.
const FAMILIES: [(&str, &Icon); 17] = [
    ("claude", &CLAUDE),
    ("opus", &CLAUDE),
    ("sonnet", &CLAUDE),
    ("haiku", &CLAUDE),
    ("fable", &CLAUDE),
    ("gpt", &OPENAI),
    ("chatgpt", &OPENAI),
    ("codex", &OPENAI),
    ("o1", &OPENAI),
    ("o3", &OPENAI),
    ("o4", &OPENAI),
    ("gemini", &ANTIGRAVITY),
    ("grok", &XAI),
    ("devin", &DEVIN),
    ("swe", &DEVIN),
    ("kiro", &KIRO),
    ("replay", &REPLAY),
];

fn family(word: &str) -> Option<&'static Icon> {
    FAMILIES.iter().find_map(|&(prefix, mark)| {
        let rest = word.strip_prefix(prefix)?;
        (rest.is_empty() || rest.starts_with(['-', '_', ' ', '.', ':', '/', '('])).then_some(mark)
    })
}

/// The brand mark of a provider or model, if T3 Code knows one: a driver kind (`claudeAgent`),
/// an instance id or display name (`Grok Build`), or a model slug or name, bare or behind its
/// vendor (`claude-opus-5-5`, `GPT-6 Astra`, `x-ai/grok-5`).
#[must_use]
pub fn brand(provider_or_model: &str) -> Option<&'static Icon> {
    let word = provider_or_model.trim().to_lowercase();
    let exact = |word: &str| {
        NAMES
            .iter()
            .find_map(|&(name, mark)| (name == word).then_some(mark))
    };
    exact(&word).or_else(|| family(&word)).or_else(|| {
        // `vendor/model`: the model says more than the vendor that serves it.
        let (vendor, model) = word.rsplit_once('/')?;
        let model = model.trim();
        let vendor = vendor.rsplit('/').next().unwrap_or(vendor).trim();
        exact(model)
            .or_else(|| family(model))
            .or_else(|| exact(vendor))
    })
}

/// The mark for a provider or model ([`brand`]), or Lucide's `bot` for one without a brand.
#[must_use]
pub fn for_provider(provider_or_model: &str) -> &'static Icon {
    brand(provider_or_model).unwrap_or(&icons::BOT)
}

/// A provider or model's mark at `size` points. Marks that follow the theme draw in `color`
/// (the web passes the foreground); the ones with brand colours keep them.
pub fn provider_glyph(provider_or_model: &str, size: f32, color: Color) -> El {
    icon(for_provider(provider_or_model), size).color(color)
}

/// `providerInstanceInitials`: two words' first letters, or one word's first two.
fn initials(label: &str) -> String {
    let words: Vec<&str> = label
        .split(|glyph: char| {
            glyph.is_whitespace() || (glyph.is_ascii_punctuation() && glyph != '\'')
        })
        .filter(|word| !word.is_empty())
        .collect();
    match words.as_slice() {
        [] => String::new(),
        [word] => word.chars().take(2).collect::<String>().to_uppercase(),
        [first, second, ..] => first
            .chars()
            .take(1)
            .chain(second.chars().take(1))
            .collect::<String>()
            .to_uppercase(),
    }
}

/// A provider instance's mark at `size` (`ProviderInstanceIcon`), as the model picker and
/// Settings → Providers draw it: its driver's brand in the web's ink for each appearance, an ACP
/// registry agent's glyph in the muted ink, else its initials.
pub fn provider_mark(provider: &ProviderSummary, size: f32, palette: &Palette) -> El {
    instance_mark(
        &provider.driver,
        provider.label(),
        provider.icon_url.as_deref(),
        size,
        palette,
    )
}

/// [`provider_mark`] for an instance the server may not list yet: its driver kind, name and ACP
/// registry icon.
pub fn instance_mark(
    driver: &str,
    label: &str,
    icon_url: Option<&str>,
    size: f32,
    palette: &Palette,
) -> El {
    let theme = |light: u32, dark: u32| srgb(if palette.dark { dark } else { light });
    let mark = match driver {
        "codex" => provider_glyph("codex", size, theme(0x00_0000, 0xff_ffff)),
        "opencode" => provider_glyph("opencode", size, theme(0x21_1e1e, 0xf1_ecec)),
        driver @ ("claudeAgent" | "antigravity" | "kiro" | "muse") => {
            provider_glyph(driver, size, palette.foreground)
        }
        driver @ ("cursor" | "fx" | "pi") => {
            provider_glyph(driver, size, theme(0x0f_0f0f, 0xf5_f5f5))
        }
        // A registry agent's own glyph is recoloured to the muted ink; the registry's mark
        // stands in for one this build does not carry.
        "acpRegistry" => {
            let devin = icon_url.is_some_and(|url| url.ends_with("/devin.svg"));
            icon(if devin { &DEVIN } else { &ACP_REGISTRY }, size).color(palette.muted)
        }
        _ => text(initials(label))
            .font(rune::tok::TextStyle::new(size * 0.45, 600.0).lh(size))
            .color(palette.foreground),
    };
    el().size(size, size).center().child(mark)
}

/// The drivers [`instance_mark`] draws in their own web colours.
const INSTANCE_DRIVERS: [&str; 10] = [
    "codex",
    "opencode",
    "claudeAgent",
    "antigravity",
    "kiro",
    "muse",
    "cursor",
    "fx",
    "pi",
    "acpRegistry",
];

/// A subagent's mark (`EnvironmentSubagentAvatar`, `ThreadRelationshipIcon`): the provider
/// instance it runs on as this client lists it, else its own `driver` unless that only labels a
/// task in a linked environment (`remote`), else its `instance` id where that names a driver
/// T3 Code knows (a linked environment's `pi`). `None` leaves the caller its Lucide `bot`.
pub fn agent_mark(
    providers: &[ProviderSummary],
    (driver, instance): (&str, &str),
    size: f32,
    palette: &Palette,
) -> Option<El> {
    if let Some(provider) = providers
        .iter()
        .find(|provider| !instance.is_empty() && provider.instance_id == instance)
    {
        return Some(provider_mark(provider, size, palette).label(provider.label().to_owned()));
    }
    let kind = [driver, instance]
        .into_iter()
        .find(|kind| *kind != "remote" && brand(kind).is_some())?;
    let mark = if INSTANCE_DRIVERS.contains(&kind) {
        instance_mark(kind, kind, None, size, palette)
    } else {
        el().size(size, size)
            .center()
            .child(provider_glyph(kind, size, palette.foreground))
    };
    Some(mark.label(kind.to_owned()))
}

#[cfg(test)]
mod tests {
    use rune::Icon;

    use super::{
        ACP_REGISTRY, ANTHROPIC, ANTIGRAVITY, CLAUDE, CURSOR, DEVIN, FX, KIRO, MUSE, OLLAMA,
        OPENAI, OPENCODE, OPENROUTER, PI, REPLAY, XAI, brand, for_provider, initials,
    };
    use crate::icons;

    const ALL: [&Icon; 15] = [
        &CLAUDE,
        &OPENAI,
        &ANTHROPIC,
        &ANTIGRAVITY,
        &CURSOR,
        &XAI,
        &DEVIN,
        &OPENCODE,
        &KIRO,
        &PI,
        &MUSE,
        &FX,
        &OPENROUTER,
        &OLLAMA,
        &ACP_REGISTRY,
    ];

    #[test]
    fn every_mark_is_real_geometry_in_a_valid_view_box() {
        let mut names = std::collections::HashSet::new();
        for mark in ALL {
            assert!(names.insert(mark.name), "{} is named twice", mark.name);
            let [_, _, width, height] = mark.view_box().expect(mark.name);
            assert!(width > 0.0 && height > 0.0, "{}", mark.name);
            let paths: Vec<&str> = mark
                .body
                .split(" d=\"")
                .skip(1)
                .filter_map(|rest| rest.split('"').next())
                .collect();
            assert!(!paths.is_empty(), "{} has no path", mark.name);
            for d in paths {
                assert!(d.starts_with(['M', 'm']), "{}: {d:.24}", mark.name);
                assert!(d.len() > 16, "{}: {d}", mark.name);
            }
            let paints = ["currentColor", "fill=\"#", "fill=\"url(#"]
                .iter()
                .any(|paint| mark.body.contains(paint));
            assert!(paints, "{} paints nothing", mark.name);
        }
    }

    #[test]
    fn providers_and_models_find_the_web_s_mark() {
        let cases: [(&str, &Icon); 34] = [
            ("codex", &OPENAI),
            ("claudeAgent", &CLAUDE),
            ("antigravity", &ANTIGRAVITY),
            ("cursor", &CURSOR),
            ("Grok Build", &CURSOR),
            ("grok", &XAI),
            ("opencode", &OPENCODE),
            ("kiro", &KIRO),
            ("pi", &PI),
            ("muse", &MUSE),
            ("Muse Code", &MUSE),
            ("fx", &FX),
            ("acpRegistry", &ACP_REGISTRY),
            ("Replay (dev)", &REPLAY),
            ("openrouter", &OPENROUTER),
            ("ollama", &OLLAMA),
            ("anthropic", &ANTHROPIC),
            ("claude-opus-5-5", &CLAUDE),
            ("Claude Sonnet 5.5", &CLAUDE),
            ("opus", &CLAUDE),
            ("gpt-6-astra", &OPENAI),
            ("GPT-5.4 Mini", &OPENAI),
            ("o3-mini", &OPENAI),
            ("gemini-3-pro", &ANTIGRAVITY),
            ("Gemini 3 Flash", &ANTIGRAVITY),
            ("grok-5", &XAI),
            ("x-ai/grok-4-fast", &XAI),
            ("anthropic/claude-sonnet-5", &CLAUDE),
            ("openai/gpt-oss-120b", &OPENAI),
            ("swe-2", &DEVIN),
            ("SWE-2 High", &DEVIN),
            ("devin", &DEVIN),
            ("  Kiro  ", &KIRO),
            ("kiro-auto", &KIRO),
        ];
        for (name, mark) in cases {
            assert_eq!(for_provider(name).name, mark.name, "{name}");
        }
        for unknown in ["", "llama-4", "mistral/large", "pick", "piano", "gptq"] {
            assert!(brand(unknown).is_none(), "{unknown}");
            assert_eq!(for_provider(unknown).name, icons::BOT.name);
        }
    }

    #[test]
    fn initials_stand_in_for_a_mark_this_build_lacks() {
        assert_eq!(initials("Grok"), "GR");
        assert_eq!(initials("Codex (hub)"), "CH");
        assert_eq!(initials(""), "");
    }
}
