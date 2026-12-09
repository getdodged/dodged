<?php
require __DIR__ . '/site.php';

header('Content-Type: text/html; charset=utf-8');
header('Content-Language: ' . $LANGS[$lang][0]);
header('X-Content-Type-Options: nosniff');
header('Referrer-Policy: strict-origin-when-cross-origin');
header('X-Frame-Options: DENY');
header("Content-Security-Policy: frame-ancestors 'none'; object-src 'none'; base-uri 'none'");
if ($langParam === '') header('Vary: Accept-Language');  // без ?lang= язык выбран по браузеру

$card = $SITE . 'brand/card.png';
$J = JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_HEX_TAG | JSON_HEX_AMP;
$app = array(
  '@type' => 'SoftwareApplication',
  '@id' => $SITE . '#app',
  'name' => 'DODGED',
  'description' => t('meta.desc'),
  'url' => $SITE,
  'image' => $card,
  'inLanguage' => $LANGS[$lang][0],
  'applicationCategory' => 'GameApplication',
  'operatingSystem' => 'Windows 10, Windows 11',
  'softwareVersion' => $build['version'],
  'downloadUrl' => $SITE . $build['file'],
  'fileSize' => $mb . ' MB',
  'license' => array('https://www.apache.org/licenses/LICENSE-2.0', 'https://opensource.org/licenses/MIT'),
  'isAccessibleForFree' => true,
  'offers' => array('@type' => 'Offer', 'price' => '0', 'priceCurrency' => 'USD'),
);
if ($GITHUB !== '') { $app['sameAs'] = array($GITHUB); $app['codeRepository'] = $GITHUB; }
$ld = array('@context' => 'https://schema.org', '@graph' => array(
  array('@type' => 'WebSite', '@id' => $SITE . '#site', 'name' => 'DODGED', 'url' => $SITE, 'inLanguage' => array('ru', 'en', 'zh-CN')),
  $app,
));
?>
<!doctype html>
<html lang="<?= $LANGS[$lang][0] ?>">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title><?= h(t('meta.title')) ?></title>
<meta name="description" content="<?= h(t('meta.desc')) ?>">
<meta name="robots" content="index, follow, max-image-preview:large, max-snippet:-1">
<link rel="canonical" href="<?= h($canonical) ?>">
<?php foreach ($LANGS as $code => $l) { ?>
<link rel="alternate" hreflang="<?= $l[0] ?>" href="<?= h($SITE) ?>?lang=<?= $code ?>">
<?php } ?>
<link rel="alternate" hreflang="x-default" href="<?= h($SITE) ?>">
<link rel="preload" href="fonts/manrope-latin.woff2" as="font" type="font/woff2" crossorigin>
<?php if ($lang === 'ru') { ?>
<link rel="preload" href="fonts/manrope-cyrillic.woff2" as="font" type="font/woff2" crossorigin>
<?php } ?>
<meta property="og:type" content="website">
<meta property="og:site_name" content="DODGED">
<meta property="og:url" content="<?= h($canonical) ?>">
<meta property="og:title" content="<?= h(t('meta.title')) ?>">
<meta property="og:description" content="<?= h(t('meta.desc')) ?>">
<meta property="og:image" content="<?= h($card) ?>">
<meta property="og:image:type" content="image/png">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="<?= h(t('meta.alt')) ?>">
<meta property="og:locale" content="<?= $LANGS[$lang][1] ?>">
<?php foreach ($LANGS as $code => $l) if ($code !== $lang) { ?>
<meta property="og:locale:alternate" content="<?= $l[1] ?>">
<?php } ?>
<meta name="twitter:card" content="summary_large_image">
<meta name="twitter:title" content="<?= h(t('meta.title')) ?>">
<meta name="twitter:description" content="<?= h(t('meta.desc')) ?>">
<meta name="twitter:image" content="<?= h($card) ?>">
<meta name="twitter:image:alt" content="<?= h(t('meta.alt')) ?>">
<meta name="application-name" content="DODGED">
<meta name="apple-mobile-web-app-title" content="DODGED">
<meta name="theme-color" content="#021433">
<meta name="color-scheme" content="dark">
<meta name="format-detection" content="telephone=no">
<link rel="icon" href="brand/dodged-mark.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="brand/touch-icon.png">
<script type="application/ld+json"><?= json_encode($ld, $J) ?></script>
<style>
/*
 * Лендинг DODGED — Aqua / Aero / Y2K на тёмной теме лаунчера.
 * Одна сцена сверху вниз: свет с поверхности, сфера с орбитами, вода, глубина.
 * Плит и рамок нет: текст стоит на свету, разделы делят воздух и тонкие лучи.
 * Материалы: гель (главная кнопка), жемчуг (вторая кнопка), хром (акцентное слово).
 */
@font-face{font-family:"Manrope";src:url(fonts/manrope-cyrillic.woff2) format("woff2");font-weight:400 800;font-display:swap;unicode-range:U+0400-045F,U+0490-0491,U+04B0-04B1,U+2116}
@font-face{font-family:"Manrope";src:url(fonts/manrope-latin.woff2) format("woff2");font-weight:400 800;font-display:swap;unicode-range:U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,U+2000-206F,U+2074,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD}
@font-face{font-family:"DotGothic16";src:url(fonts/dotgothic16-latin.woff2) format("woff2");font-weight:400;font-display:swap}

:root{
  color-scheme:dark;
  --ink:#f2f9ff; --ink-2:#bcd8f0; --ink-3:#86add4;
  --accent:#5fd0ff; --hot:#ff8fd0;
  --bg:#021433;
  --gloss:linear-gradient(180deg,#7cd8ff 0%,#28a8f0 48%,#0a6ce0 52%,#2caef4 100%);
  --pearl:linear-gradient(180deg,rgb(255 255 255/.13),rgb(255 255 255/.05));
  --chrome:linear-gradient(180deg,#ffffff 0%,#eef9ff 40%,#b9e6ff 52%,#6fd3ff 78%,#c9efff 100%);
  --line:linear-gradient(90deg,rgb(150 210 255/0),rgb(150 210 255/.24) 18%,rgb(150 210 255/.24) 82%,rgb(150 210 255/0));
  --pixel:"DotGothic16","Manrope",monospace;
  --ease:cubic-bezier(.2,.8,.2,1);
}
*{box-sizing:border-box}
html{scroll-behavior:smooth;scroll-padding-top:96px;background:var(--bg)}
body{margin:0;display:flow-root;font-family:"Manrope","Segoe UI",system-ui,sans-serif;font-size:16px;line-height:1.55;color:var(--ink);overflow-x:hidden;
  background:
    radial-gradient(ellipse 85% 30% at 50% 0%,rgb(46 150 255/.38),transparent 72%),
    radial-gradient(ellipse 55% 16% at 100% 48%,rgb(40 150 255/.13),transparent 70%),
    radial-gradient(ellipse 55% 16% at 0% 70%,rgb(40 150 255/.11),transparent 70%),
    radial-gradient(ellipse 75% 20% at 50% 100%,rgb(60 190 255/.20),transparent 72%),
    linear-gradient(180deg,#05285c 0%,#031c47 24%,#021330 62%,#03183d 100%);
  background-color:var(--bg)}
a{color:inherit;text-decoration:none}
button{font:inherit;color:inherit}
img,svg{display:block}
h1,h2,h3,p{margin:0}
code{font-family:"Cascadia Mono",Consolas,ui-monospace,monospace}
:focus-visible{outline:2px solid var(--accent);outline-offset:4px;border-radius:14px}
.w{position:relative;z-index:1;max-width:1120px;margin:0 auto;padding:0 32px}
@media (max-width:600px){.w{padding:0 20px}}

/* ——— свет и пузыри: один слой на всю страницу ——— */
/* Лучи с поверхности: два слоя качаются вокруг солнца в разном ритме и дышат яркостью,
   как свет сквозь рябь воды. Угол качания — свойство --ra / --rb (без поддержки @property лучи просто стоят). */
@property --ra{syntax:"<angle>";inherits:false;initial-value:148deg}
@property --rb{syntax:"<angle>";inherits:false;initial-value:152deg}
.rays{position:fixed;inset:0;z-index:0;pointer-events:none;mix-blend-mode:screen;opacity:.62;
  -webkit-mask-image:linear-gradient(180deg,#000 0%,transparent 72%);mask-image:linear-gradient(180deg,#000 0%,transparent 72%)}
.rays::before,.rays::after{content:"";position:absolute;inset:0}
.rays::before{filter:blur(10px);
  background:conic-gradient(from var(--ra) at 62% -18%,transparent 0deg,rgb(140 215 255/.11) 5deg,transparent 11deg,transparent 17deg,rgb(140 215 255/.08) 22deg,transparent 30deg,transparent 38deg,rgb(140 215 255/.10) 43deg,transparent 52deg,transparent 360deg);
  animation:sway-a 28s ease-in-out infinite alternate,glow 11s ease-in-out infinite}
.rays::after{filter:blur(4px);
  background:conic-gradient(from var(--rb) at 62% -18%,transparent 0deg,rgb(190 235 255/.09) 2deg,transparent 4deg,transparent 14deg,rgb(190 235 255/.07) 16deg,transparent 18.5deg,transparent 31deg,rgb(190 235 255/.08) 33deg,transparent 35deg,transparent 46deg,rgb(190 235 255/.06) 47.5deg,transparent 49deg,transparent 360deg);
  animation:sway-b 21s ease-in-out infinite alternate,glow 8.5s ease-in-out -3s infinite}
@keyframes sway-a{0%{--ra:146.5deg}35%{--ra:149deg}70%{--ra:147.5deg}100%{--ra:149.5deg}}
@keyframes sway-b{0%{--rb:153deg}40%{--rb:150.5deg}100%{--rb:152.5deg}}
@keyframes glow{0%,100%{opacity:1}30%{opacity:.82}55%{opacity:.96}80%{opacity:.86}}
@media (prefers-reduced-motion:reduce){.rays::before,.rays::after{animation:none}}
.sea{position:fixed;inset:0;z-index:0;pointer-events:none;overflow:hidden}
.sea i{position:absolute;bottom:-90px;left:var(--l);width:var(--s);height:var(--s);border-radius:50%;opacity:.26;
  background:radial-gradient(circle at 32% 26%,rgb(255 255 255/.9) 0,rgb(255 255 255/.24) 14%,rgb(255 255 255/.02) 56%,rgb(255 255 255/.24) 100%);
  box-shadow:0 0 0 1px rgb(255 255 255/.18) inset;animation:up var(--t) linear infinite;animation-delay:var(--d)}
@keyframes up{0%{transform:translate(0,0)}50%{transform:translate(18px,-60vh)}100%{transform:translate(-8px,-125vh)}}

/* ——— материалы ——— */
.gel{position:relative;overflow:hidden;border:1px solid rgb(95 190 255/.55);background:var(--gloss);color:#fff;text-shadow:0 -1px 0 rgb(0 40 110/.45);box-shadow:0 1px 0 rgb(255 255 255/.65) inset,0 8px 22px rgb(5 70 160/.42)}
.gel::before{content:"";position:absolute;left:7%;right:7%;top:2px;height:40%;border-radius:999px;background:linear-gradient(180deg,rgb(255 255 255/.48),rgb(255 255 255/.04));pointer-events:none}
.gel>*{position:relative}
.pearl{position:relative;border:1px solid rgb(180 225 255/.24);background:var(--pearl);color:var(--ink);box-shadow:0 1px 0 rgb(255 255 255/.22) inset,0 6px 18px rgb(0 14 48/.28);-webkit-backdrop-filter:blur(12px);backdrop-filter:blur(12px)}
.pearl:hover{background:linear-gradient(180deg,rgb(255 255 255/.20),rgb(255 255 255/.09));border-color:rgb(190 230 255/.38)}
.chrome{background:var(--chrome);-webkit-background-clip:text;background-clip:text;color:transparent;filter:drop-shadow(0 0 24px rgb(95 208 255/.22))}
.pix{font-family:var(--pixel);letter-spacing:.08em;font-size:12px;color:var(--accent)}

.btn{display:inline-flex;align-items:center;justify-content:center;gap:9px;min-height:44px;padding:0 22px;border-radius:999px;font-size:15px;font-weight:700;cursor:pointer;white-space:nowrap;transition:transform 140ms var(--ease),filter 140ms var(--ease),background 140ms var(--ease),border-color 140ms var(--ease)}
.btn:hover{transform:translateY(-1px);filter:brightness(1.05)}
.btn:active{transform:none}
/* Рамка фокуса кнопок — тонкое кольцо по форме кнопки, только при работе с клавиатуры. */
.btn:focus-visible{outline:2px solid rgb(95 208 255/.75);outline-offset:3px;border-radius:999px}
.btn:focus:not(:focus-visible){outline:none}
.btn.xl{min-height:54px;padding:0 28px;font-size:16px}
.btn small{font-weight:600;font-size:12.5px;opacity:.82}
.btn.round{width:38px;min-height:38px;padding:0}
.pulse{animation:pulse 3.2s ease-in-out infinite}
@keyframes pulse{0%,100%{box-shadow:0 1px 0 rgb(255 255 255/.65) inset,0 8px 22px rgb(5 70 160/.42)}50%{box-shadow:0 1px 0 rgb(255 255 255/.65) inset,0 0 0 4px rgb(95 208 255/.12),0 0 28px rgb(95 208 255/.34),0 8px 22px rgb(5 70 160/.42)}}

/* ——— меню ——— */
.nav{position:sticky;top:14px;z-index:30;display:flex;align-items:center;justify-content:space-between;gap:14px;max-width:1120px;margin:14px auto 0;padding:6px 6px 6px 14px;border-radius:999px;background:rgb(6 22 52/.72);box-shadow:0 1px 0 rgb(255 255 255/.14) inset,0 0 0 1px rgb(160 215 255/.14),0 12px 30px rgb(0 10 38/.34);-webkit-backdrop-filter:blur(18px) saturate(1.4);backdrop-filter:blur(18px) saturate(1.4)}
.nav .logo{display:flex;align-items:center;gap:6px;font-weight:800;font-size:20px;letter-spacing:-.05em;line-height:1;color:#fff}
.nav .logo em{font-style:normal;color:var(--hot)}
.nav .logo img{width:34px;height:34px;margin:-4px}/* поле вокруг круга в файле знака не считается зазором */
.nav ul{display:flex;gap:2px;list-style:none;margin:0;padding:0}
.nav ul a{display:block;padding:8px 14px;border-radius:999px;font-size:14px;font-weight:600;color:var(--ink-2);transition:color 140ms,background 140ms}
.nav ul a:hover{color:#fff;background:rgb(255 255 255/.07)}
.nav ul a[aria-current="true"]{color:#fff;background:rgb(255 255 255/.09)}
.nav .side{display:flex;align-items:center;gap:6px}
/* язык: три кнопки-капсулы, выбранная — матовое стекло */
.lang{display:flex;gap:2px;padding:3px;border-radius:999px;background:rgb(0 12 38/.38);box-shadow:0 1px 2px rgb(0 0 0/.28) inset,0 1px 0 rgb(255 255 255/.08)}
.lang a{display:inline-flex;align-items:center;justify-content:center;min-width:34px;height:32px;padding:0 8px;white-space:nowrap;border-radius:999px;color:var(--ink-3);font-size:12px;font-weight:700;letter-spacing:.03em;transition:color 140ms,background 140ms}
.lang a:hover{color:#fff}
.lang a[aria-current="true"]{background:rgb(255 255 255/.16);color:#fff;box-shadow:0 1px 0 rgb(255 255 255/.24) inset}
/* китайский: шрифт системы для иероглифов, без сжатия трекинга */
:lang(zh) body{font-family:"Manrope","PingFang SC","Hiragino Sans GB","Microsoft YaHei","Noto Sans SC",system-ui,sans-serif}
:lang(zh) h1,:lang(zh) h2,:lang(zh) h3,:lang(zh) .pay .cap b{letter-spacing:0}
html:lang(zh) h1,html:lang(zh) h2{line-height:1.18}
:lang(zh) .pix{letter-spacing:.04em}
.nav .btn{min-height:38px;padding:0 18px;font-size:13.5px}
.nav .btn.round{padding:0}
@media (max-width:1184px){.nav{margin-left:32px;margin-right:32px}}
@media (max-width:1060px){.nav ul a{padding:8px 10px}.nav .logo span{display:none}}
@media (max-width:900px){.nav .side .round{display:none}}
@media (max-width:820px){.nav ul{display:none}}
@media (max-width:600px){.nav{margin:10px 16px 0}}

/* ——— герой ——— */
.hero{display:grid;grid-template-columns:minmax(0,1.05fr) minmax(0,.95fr);align-items:center;gap:12px;min-height:min(820px,calc(100vh - 68px));padding:clamp(36px,7vh,88px) 0 116px}
.hero h1{font-size:clamp(38px,4.4vw,60px);line-height:1.02;font-weight:800;letter-spacing:-.045em;margin-top:20px}
.hero h1 span{display:block}
@media (min-width:861px){.hero h1 span{white-space:nowrap;width:max-content;padding-right:.06em}}
.hero .sub{margin-top:24px;line-height:1.58;font-size:18px;color:var(--ink-2);max-width:460px;text-wrap:balance}
.hero .cta{display:flex;flex-wrap:wrap;gap:12px;align-items:center;margin-top:34px}
.badges{display:flex;flex-wrap:wrap;align-items:center;gap:12px 28px;margin-top:40px}
.badge{display:inline-flex;align-items:center;gap:10px;opacity:.74;transition:opacity 140ms}
.badge:hover{opacity:1}
.badge .pix{font-size:11px;color:var(--ink-3)}
.badge img{height:28px;width:auto}
.badge b{font-size:17px;font-weight:800;letter-spacing:-.01em}
.orbit{width:100%;max-width:520px;justify-self:center;overflow:visible}
.orbit .core{transform-origin:260px 262px;animation:bob 7s ease-in-out infinite}
@keyframes bob{0%,100%{transform:translateY(-6px)}50%{transform:translateY(8px)}}
@media (max-width:860px){
  .hero{grid-template-columns:minmax(0,1fr);min-height:0;padding:12px 0 120px;text-align:center}
  .orbit{order:-1;max-width:300px;margin-bottom:-6px}
  .hero .sub{margin-left:auto;margin-right:auto;font-size:17px}
  .hero .cta,.badges{justify-content:center}
}

/* Поверхность воды под героем: три слоя волн разной длины, вниз вода растворяется в глубине. */
.water{position:relative;z-index:1;height:180px;margin-top:-120px;overflow:hidden;pointer-events:none;
  background:radial-gradient(ellipse 34% 46% at 72% 74%,rgb(140 220 255/.14),transparent 72%);
  -webkit-mask-image:linear-gradient(180deg,#000 38%,transparent 100%);mask-image:linear-gradient(180deg,#000 38%,transparent 100%)}
.water svg{position:absolute;left:0;top:0;width:200%;min-width:2400px;height:100%;animation:drift var(--t) linear infinite}
.water .back{animation-direction:reverse}
@keyframes drift{to{transform:translateX(-50%)}}

/* Якорь меню ставит начало содержимого раздела с аккуратным воздухом под шапкой. */
.block{--pt:clamp(76px,9vw,124px);padding-top:var(--pt);scroll-margin-top:calc(-1 * var(--pt) + 16px)}

/* ——— зачем: одна ось по центру — заголовок, абзац, пять компактных сфер ——— */
.why{--pt:clamp(44px,6vw,80px);display:flex;flex-direction:column;align-items:center;text-align:center}
.why h2{font-size:clamp(28px,4vw,50px);line-height:1.06;font-weight:800;letter-spacing:-.04em;margin-top:14px;text-wrap:balance}
.why h2 span{white-space:nowrap}
@media (max-width:600px){.why h2 span{white-space:normal}}
.why .lead{margin-top:20px;max-width:620px;font-size:18px;color:var(--ink-2);text-wrap:balance}
.why .lead b{color:var(--ink);font-weight:700}
.kinds{display:flex;flex-wrap:wrap;justify-content:center;gap:22px clamp(16px,3.6vw,48px);margin:clamp(34px,4.5vw,52px) 0 0;padding:0;list-style:none}
.kinds li{display:flex;flex-direction:column;align-items:center;gap:12px;min-width:86px;font-size:15px;font-weight:700;color:var(--ink-2)}
.kinds .node{width:62px;box-shadow:0 0 0 3px rgb(255 255 255/.06),0 12px 22px rgb(0 18 60/.45),0 1px 0 rgb(255 255 255/.65) inset;transition:transform 220ms var(--ease)}
.kinds li:hover .node{transform:translateY(-4px)}
.kinds li:hover{color:var(--ink)}
.why .free{margin-top:clamp(26px,3.5vw,38px);font-size:14.5px;color:var(--ink-3);text-wrap:balance}

/* ——— манифест: чистая сетка 2×2 ——— */
.creed{list-style:none;margin:0;padding:44px 0 0;display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:36px 56px;background:var(--line) top/100% 1px no-repeat}
.creed li{display:flex;flex-direction:column;gap:8px}
.creed h2{font-size:clamp(21px,2.2vw,28px);line-height:1.15;font-weight:800;letter-spacing:-.03em}
.creed p{color:var(--ink-2);font-size:15.5px;line-height:1.55;max-width:460px}
.creed p a{color:var(--ink);font-weight:700;white-space:nowrap}
.creed p a:hover{color:var(--accent)}
@media (max-width:780px){.creed{grid-template-columns:1fr;gap:28px}}

/* ——— TON: игрок → GRAM → автор ——— */
.ton{display:flex;flex-direction:column;align-items:center;text-align:center}
.ton h2{font-size:clamp(34px,5vw,68px);line-height:1;font-weight:800;letter-spacing:-.045em}
.ton .lead{margin-top:16px;max-width:560px;font-size:18px;color:var(--ink-2);text-wrap:balance}
.pay{display:grid;grid-template-columns:auto minmax(0,1fr) auto minmax(0,1fr) auto;align-items:center;justify-items:center;gap:0 clamp(6px,2vw,24px);width:100%;max-width:820px;margin-top:clamp(42px,5vw,68px)}
.node{position:relative;width:clamp(52px,6.5vw,76px);aspect-ratio:1;border-radius:50%;display:grid;place-items:center;border:1px solid var(--e,#0b5bb5);background:radial-gradient(circle at 50% 118%,var(--c1),transparent 58%),linear-gradient(180deg,var(--c1),var(--c2));box-shadow:0 0 0 3px rgb(255 255 255/.06),0 14px 24px rgb(0 20 70/.5),0 1px 0 rgb(255 255 255/.65) inset}
.node::before{content:"";position:absolute;left:13%;right:13%;top:5%;height:45%;border-radius:50%;background:linear-gradient(180deg,rgb(255 255 255/.8),rgb(255 255 255/.05))}
.node svg{position:relative;width:44%;height:44%}
.pipe{position:relative;width:100%;height:8px;border-radius:999px;background:linear-gradient(180deg,#06101f,#14243a);box-shadow:0 2px 4px rgb(0 0 0/.5) inset,0 1px 0 rgb(255 255 255/.14);overflow:hidden}
.pipe::before{content:"";position:absolute;inset:2px;border-radius:999px;background:linear-gradient(90deg,rgb(95 208 255/0),#5fd0ff 50%,rgb(95 208 255/0)) 0 0/45% 100% no-repeat;animation:flow 2.4s linear infinite;animation-delay:var(--d,0s)}
@keyframes flow{from{background-position:-90% 0}to{background-position:190% 0}}
.coin{position:relative;width:clamp(84px,12vw,144px);aspect-ratio:1;display:grid;place-items:center}
.coin .ripple{position:absolute;inset:0;border-radius:50%;border:1px solid rgb(120 205 255/.4);animation:ripple 4.8s linear infinite;animation-delay:var(--d,0s);opacity:0}
@keyframes ripple{0%{transform:scale(1);opacity:.6}100%{transform:scale(1.9);opacity:0}}
.coin img{position:relative;width:100%;height:auto;border-radius:50%;box-shadow:0 20px 38px rgb(0 20 70/.55),0 0 54px rgb(48 161 245/.45)}
.coin::after{content:"";position:absolute;inset:0;border-radius:50%;background:linear-gradient(180deg,rgb(255 255 255/.45),rgb(255 255 255/0) 46%);pointer-events:none}
.pay .cap{width:0;white-space:nowrap;margin-top:clamp(16px,2.4vw,26px);display:flex;flex-direction:column;align-items:center;gap:4px}
.pay .cap:nth-of-type(1){grid-column:1}.pay .cap:nth-of-type(2){grid-column:3}.pay .cap:nth-of-type(3){grid-column:5}
.pay .cap b{font-size:clamp(24px,3.4vw,42px);line-height:1;font-weight:800;letter-spacing:-.03em}
.pay .cap span{font-family:var(--pixel);font-size:clamp(10px,1.1vw,12px);letter-spacing:.08em;color:var(--ink-3);white-space:nowrap}

/* ——— раскрытия для технических хешей и адресов ——— */
.fold{margin-top:34px;width:100%;max-width:740px;display:flex;flex-direction:column;align-items:center}
.fold summary{display:inline-flex;align-items:center;gap:8px;padding:7px 16px;border-radius:999px;border:1px solid rgb(150 210 255/.18);background:rgb(255 255 255/.03);color:var(--ink-3);font-size:13px;font-weight:600;cursor:pointer;list-style:none;user-select:none;transition:color 140ms,border-color 140ms,background 140ms}
.fold summary::-webkit-details-marker{display:none}
.fold summary::after{content:"";width:7px;height:7px;border-right:1.6px solid currentColor;border-bottom:1.6px solid currentColor;transform:rotate(45deg) translateY(-2px);opacity:.7;transition:transform 180ms var(--ease)}
.fold[open] summary::after{transform:rotate(-135deg) translateY(-1px)}
.fold summary:hover,.fold[open] summary{color:var(--ink);border-color:rgb(150 210 255/.32);background:rgb(255 255 255/.06)}
.fold .sums{margin-top:16px;padding:16px 20px;border-radius:16px;background:rgb(4 16 42/.52);border:1px solid rgb(150 210 255/.12)}

.duo h2{font-size:clamp(28px,3.8vw,46px);line-height:1.05;font-weight:800;letter-spacing:-.038em;margin-top:10px}

/* ——— игрокам | разработчикам ——— */
.duo{display:grid;grid-template-columns:minmax(0,1fr) 1px minmax(0,1fr);gap:0 56px}
.duo .rule{background:linear-gradient(180deg,rgb(150 210 255/0),rgb(150 210 255/.26) 20%,rgb(150 210 255/.26) 80%,rgb(150 210 255/0))}
.duo ul{list-style:none;margin:30px 0 0;padding:0;display:flex;flex-direction:column;gap:20px}
.duo li{display:grid;grid-template-columns:16px 1fr;gap:14px;font-size:17.5px;font-weight:700;line-height:1.35}
.duo li::before{content:"";width:10px;height:10px;margin-top:7px;border-radius:50%;border:1px solid rgb(95 190 255/.65);background:var(--gloss);box-shadow:0 0 10px rgb(95 208 255/.4)}
.duo .dev li::before{border-color:rgb(255 143 208/.65);background:linear-gradient(180deg,#ffb4e2,#d62a8e);box-shadow:0 0 10px rgb(255 95 176/.35)}
.duo li span{display:block;margin-top:4px;font-size:14.5px;font-weight:400;line-height:1.5;color:var(--ink-2)}
@media (max-width:860px){.duo{grid-template-columns:1fr;gap:56px 0}.duo .rule{display:none}}

/* ——— дорожная карта ——— */
.road{display:flex;flex-direction:column;align-items:center;text-align:center}
.road h2{font-size:clamp(30px,4.2vw,52px);line-height:1.04;font-weight:800;letter-spacing:-.04em;margin-top:10px}
.steps{--n:clamp(54px,5.5vw,72px);--g:clamp(10px,1.4vw,20px);width:100%;margin:clamp(40px,5vw,64px) 0 0;padding:0;list-style:none;display:grid;grid-template-columns:repeat(4,minmax(0,1fr))}
.steps li{position:relative;display:flex;flex-direction:column;align-items:center;padding:0 12px}
.steps .pipe{position:absolute;left:calc(50% + var(--n)/2 + var(--g));width:calc(100% - var(--n) - 2*var(--g));top:calc(var(--n)/2 - 4px)}
.steps .done .pipe{background:linear-gradient(180deg,#8d99a8,#5b6676);box-shadow:0 1px 0 rgb(255 255 255/.18) inset}
.steps .pipe::before{display:none}
.steps .now .pipe::before{display:block;right:auto;width:40%;animation:none;background:linear-gradient(180deg,#8be0ff,#2fb0f4 50%,#0a6fe0);box-shadow:0 0 10px rgb(95 208 255/.6)}
.steps .node{width:var(--n);margin-bottom:22px}
.steps li:not(.now) .node{filter:saturate(.4) brightness(.8)}
.steps .done .node{filter:grayscale(1) brightness(.8)}
.steps .now .node{box-shadow:0 0 0 3px rgb(255 255 255/.08),0 0 28px rgb(95 208 255/.45),0 14px 24px rgb(0 20 70/.5),0 1px 0 rgb(255 255 255/.65) inset}
.steps .ring{position:absolute;inset:-1px;border-radius:50%;border:1px solid rgb(120 205 255/.45);opacity:0;animation:halo 4.8s ease-out infinite;animation-delay:var(--d,0s)}
@keyframes halo{0%{transform:scale(1);opacity:.3}100%{transform:scale(1.38);opacity:0}}
.steps .pix{font-size:12px;color:var(--ink-3)}
.steps .now .pix{color:var(--accent)}
.steps h3{margin-top:8px;font-size:clamp(19px,2vw,25px);line-height:1.1;font-weight:800;letter-spacing:-.025em}
.steps .now h3{background:var(--chrome);-webkit-background-clip:text;background-clip:text;color:transparent}
.steps p{margin-top:8px;max-width:225px;font-size:14.5px;line-height:1.48;color:var(--ink-2);text-wrap:balance}
.steps li:not(.now) h3,.steps li:not(.now) p{color:var(--ink-3)}
@media (max-width:860px){
  .steps{--n:56px;--g:10px;grid-template-columns:minmax(0,1fr);gap:36px 0;max-width:460px;text-align:left}
  .steps li{display:grid;grid-template-columns:var(--n) minmax(0,1fr);column-gap:18px;align-items:start;justify-items:start;padding:0}
  .steps .pipe{left:calc(var(--n)/2 - 4px);width:8px;top:calc(var(--n) + var(--g));height:calc(100% + 36px - var(--n) - 2*var(--g))}
  .steps .now .pipe::before{right:2px;bottom:auto;width:auto;height:40%;background:linear-gradient(90deg,#8be0ff,#2fb0f4 50%,#0a6fe0)}
  .steps .node{grid-row:1/4;margin:0}
  .steps .pix{margin-top:4px}
  .steps h3{margin-top:4px}
  .steps p{margin-top:6px;max-width:none}
}

/* ——— скачать: лаконичная фокусная секция ——— */
.get{display:flex;flex-direction:column;align-items:center;text-align:center;padding-bottom:24px}
.get .meta{color:var(--accent)}
.get h2{margin-top:14px;font-size:clamp(36px,5.2vw,66px);line-height:1;font-weight:800;letter-spacing:-.045em}
.get p{margin:18px 0 32px;max-width:520px;color:var(--ink-2);font-size:17.5px;line-height:1.55;text-wrap:balance}
.get .cta{display:flex;flex-wrap:wrap;justify-content:center;gap:12px}
.sums{display:flex;flex-direction:column;gap:8px;width:100%}
.sum{display:flex;align-items:center;justify-content:center;gap:12px;font-size:12.5px;color:var(--ink-3)}
.sum .pix{flex:none;width:72px;text-align:right;font-size:11.5px}
.sum code{min-width:0;overflow-wrap:anywhere;text-align:left;color:var(--ink-2)}
@media (max-width:700px){.sum code{white-space:nowrap;overflow:hidden;text-overflow:ellipsis;overflow-wrap:normal}.sum .pix{width:auto;min-width:56px}.sum{gap:8px}}
.copy{flex:none;border:0;text-decoration:none;background:none;cursor:pointer;color:var(--ink-3);font-size:12px;font-weight:700;padding:4px 10px;border-radius:999px;transition:color 140ms,background 140ms}
.copy:hover{color:#fff;background:rgb(255 255 255/.08)}
.copy.done{color:#7dffd6}
/* Проверки файла: одна спокойная строка логотипов; при наведении — свой цвет. */
.scan{margin-top:34px;display:flex;flex-wrap:wrap;justify-content:center;align-items:center;gap:10px 26px}
.scan .pix{font-size:11px;color:var(--ink-3);opacity:.8}
.scan a{display:flex;align-items:center;padding:5px 2px;border-radius:8px}
.scan img{display:block;height:var(--h,17px);width:auto;filter:brightness(0) invert(1);opacity:.48;transition:opacity 160ms var(--ease),filter 160ms var(--ease),transform 160ms var(--ease)}
.scan a:hover img,.scan a:focus-visible img{filter:none;opacity:1;transform:translateY(-1px)}
@media (max-width:600px){.scan{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));justify-items:center;width:100%;max-width:340px;gap:6px 16px}.scan .pix{grid-column:1/-1}}
.get p.caution{margin:20px 0 0;max-width:520px;color:var(--ink-3);font-size:13px;line-height:1.5;text-wrap:balance;opacity:.88}
.get .fold{margin-top:20px}

/* ——— окно инструкции при скачивании: тёмное стекло, как вся страница ——— */
.dlm[hidden]{display:none}
.dlm{position:fixed;inset:0;z-index:100;display:grid;grid-template-columns:minmax(0,1fr);place-items:center;padding:24px;overflow-y:auto;
  background:rgb(1 8 24/.62);-webkit-backdrop-filter:blur(12px) saturate(1.2);backdrop-filter:blur(12px) saturate(1.2);
  animation:dlm-fade 160ms var(--ease)}
@keyframes dlm-fade{from{opacity:0}to{opacity:1}}
.dlm-card{position:relative;width:100%;max-width:700px;min-width:0;padding:26px 28px 22px;border-radius:24px;color:var(--ink);text-align:left;
  background:radial-gradient(ellipse 80% 40% at 50% 0%,rgb(46 150 255/.16),transparent 70%),linear-gradient(180deg,#0a2350 0%,#061838 100%);
  border:1px solid rgb(150 210 255/.16);
  box-shadow:0 1px 0 rgb(255 255 255/.10) inset,0 30px 80px rgb(0 6 24/.7);
  animation:dlm-pop 200ms var(--ease)}
@keyframes dlm-pop{from{opacity:0;transform:translateY(10px) scale(.98)}to{opacity:1;transform:none}}
.dlm-x{position:absolute;top:14px;right:14px;width:34px;height:34px;border-radius:50%;border:0;background:transparent;color:var(--ink-3);display:grid;place-items:center;cursor:pointer;transition:background 140ms,color 140ms}
.dlm-x:hover{background:rgb(255 255 255/.08);color:#fff}
.dlm-head{display:flex;align-items:center;gap:12px;padding-right:36px}
.dlm-ico{position:relative;flex:none;width:34px;height:34px;border-radius:50%;display:grid;place-items:center;border:1px solid rgb(95 190 255/.55);background:var(--gloss);
  box-shadow:0 1px 0 rgb(255 255 255/.6) inset,0 4px 14px rgb(5 90 200/.45)}
.dlm-ico::before{content:"";position:absolute;left:15%;right:15%;top:5%;height:42%;border-radius:50%;background:linear-gradient(180deg,rgb(255 255 255/.7),rgb(255 255 255/.04))}
.dlm-ico svg{position:relative;width:17px;height:17px}
.dlm-head h2{font-size:clamp(19px,2.2vw,22px);line-height:1.2;font-weight:800;letter-spacing:-.025em;color:#fff}
.dlm-sub{margin-top:10px;font-size:14px;line-height:1.55;color:var(--ink-2)}
.dlm-grid{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:18px 16px;margin-top:20px}
.dlm-step{display:flex;flex-direction:column}
.dlm-shot{position:relative;height:164px;border-radius:14px;overflow:hidden;border:1px solid rgb(150 210 255/.14);user-select:none}
.dlm-cap{display:flex;align-items:flex-start;gap:9px;margin-top:10px;font-size:13.5px;font-weight:600;line-height:1.4;color:var(--ink)}
.dlm-num{flex:none;width:20px;height:20px;border-radius:50%;display:grid;place-items:center;font-size:11px;font-weight:800;color:#fff;margin-top:1px;
  border:1px solid rgb(95 190 255/.55);background:var(--gloss);box-shadow:0 1px 0 rgb(255 255 255/.5) inset}
.sh-ptr{position:absolute;width:18px;height:18px;pointer-events:none;filter:drop-shadow(0 2px 3px rgb(0 0 0/.45))}

/* шаг 1: предупреждение загрузок браузера (тёмная тема браузера) */
.shot-dl{background:#1b2233;padding:9px 11px}
.sh-bar{display:flex;align-items:center;justify-content:space-between;font-size:11px;font-weight:700;color:#d9e3f0;padding:0 2px}
.sh-bar-ico{display:flex;align-items:center;gap:7px;opacity:.5}
.sh-card{position:relative;margin-top:6px;background:#262f43;border:1px solid #333e55;border-radius:10px;padding:9px 10px 8px;box-shadow:0 4px 12px rgb(0 0 0/.25);height:124px;display:flex;flex-direction:column;justify-content:space-between}
.sh-t{font-size:10.5px;font-weight:700;line-height:1.22;color:#eef4fb}
.sh-p{margin-top:3px;font-size:8.8px;line-height:1.25;color:#9aa9bd;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden}
.sh-meta{margin-top:4px;font-size:8.5px;line-height:1.3;color:#8494aa}
.sh-acts{position:relative;display:flex;justify-content:flex-end;align-items:center;gap:6px;margin-top:4px}
.sh-keep{position:absolute;right:0;bottom:28px;background:#2f3a52;color:#fff;font-size:10.5px;font-weight:800;padding:5px 10px;border-radius:7px;border:2px solid var(--accent);
  box-shadow:0 0 0 3px rgb(95 208 255/.2),0 6px 14px rgb(0 0 0/.3);white-space:nowrap}
.sh-keep .sh-ptr{right:-8px;bottom:-11px}
.sh-cancel{font-size:9.8px;font-weight:600;padding:4px 9px;border-radius:5px;border:1px solid #46526b;background:#2b3448;color:#d9e3f0;white-space:nowrap}
.sh-del{display:inline-flex;align-items:center;gap:5px;font-size:9.8px;font-weight:700;padding:3px 4px 3px 9px;border-radius:5px;background:#e8eef6;color:#111827;white-space:nowrap}
.sh-chev{display:grid;place-items:center;width:16px;height:16px;border-radius:4px;border:1.5px solid #0a8fd8;color:#0a6fe0;font-size:8px;line-height:1}

/* шаг 2: открыть скачанный файл */
.shot-open{background:#1b2233;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:10px}
.sh-tile{position:relative;width:56px;height:56px;border-radius:14px;background:#262f43;border:2px solid var(--accent);
  box-shadow:0 0 0 4px rgb(95 208 255/.16),0 8px 18px rgb(0 0 0/.3);display:grid;place-items:center}
.sh-tile .sh-ptr{right:-7px;bottom:-10px}
.sh-fn{font-size:12.5px;font-weight:700;color:#d9e3f0}

/* шаги 3 и 4: Windows Defender SmartScreen */
.shot-ss{background:linear-gradient(155deg,#0072c6 0%,#005aa0 100%);color:#fff;padding:13px 14px 11px;display:flex;flex-direction:column;justify-content:space-between;border-color:rgb(95 190 255/.22)}
.ss-h{font-size:12.5px;font-weight:700;line-height:1.22}
.ss-p{margin-top:6px;font-size:10px;line-height:1.34;color:rgb(255 255 255/.88);display:-webkit-box;-webkit-line-clamp:3;-webkit-box-orient:vertical;overflow:hidden}
.ss-meta{margin-top:8px;font-size:10.5px;line-height:1.5;color:rgb(255 255 255/.92)}
.ss-more{position:relative;display:inline-block;margin-top:9px;padding:3px 7px;border-radius:6px;font-size:11px;font-weight:700;text-decoration:underline;text-underline-offset:2px;color:#fff;
  border:2px solid #9be6ff;background:rgb(155 230 255/.16);box-shadow:0 0 0 3px rgb(155 230 255/.18)}
.ss-more .sh-ptr{right:-9px;bottom:-11px}
.ss-acts{display:flex;justify-content:flex-end;align-items:center;gap:7px}
.ss-btn{display:inline-flex;align-items:center;justify-content:center;padding:5px 9px;border:1px solid rgb(255 255 255/.72);background:rgb(255 255 255/.06);color:#fff;font-size:10px;font-weight:600;border-radius:3px;white-space:nowrap}
.ss-btn.hl{position:relative;border:2px solid #9be6ff;background:rgb(155 230 255/.18);box-shadow:0 0 0 3px rgb(155 230 255/.2);border-radius:5px;font-weight:700;padding:4px 9px}
.ss-btn.hl .sh-ptr{right:-7px;bottom:-11px}

.dlm-notes{margin-top:18px;display:flex;flex-direction:column;gap:4px;font-size:13px;line-height:1.5;color:var(--ink-3)}
.dlm-notes a{color:var(--accent);font-weight:700;text-decoration:none;white-space:nowrap}
.dlm-notes a:hover{color:#fff;text-decoration:underline;text-underline-offset:2px}
.dlm-foot{margin-top:18px;padding-top:16px;background:var(--line) top/100% 1px no-repeat;display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap}
.dlm-retry{font-size:13.5px;font-weight:600;color:var(--ink-3);transition:color 140ms}
.dlm-retry:hover{color:#fff}
.dlm-done{min-width:132px}
@media (max-width:680px){
  .dlm{padding:14px;align-items:start}
  .dlm-card{padding:22px 18px 18px;border-radius:20px}
  .dlm-grid{grid-template-columns:1fr;gap:16px}
  .dlm-foot{flex-direction:column-reverse;align-items:stretch}
  .dlm-done{width:100%}
  .dlm-retry{text-align:center}
}
@media (max-width:400px){
  .ss-btn,.ss-btn.hl{font-size:9px;padding:4px 6px}
  .sh-keep{font-size:9.8px;padding:4px 8px}
}

footer{padding:76px 0 40px;font-size:13px;color:var(--ink-3)}
footer .foot{display:flex;flex-wrap:wrap;justify-content:space-between;align-items:center;gap:14px 30px;padding-bottom:28px;background:var(--line) bottom/100% 1px no-repeat}
footer .badges{margin:0}
footer .badge img{height:26px}
footer .badge b{font-size:16px;color:var(--ink)}
footer .legal{margin-top:24px;display:flex;flex-direction:column;gap:10px;font-size:12px;line-height:1.58;color:var(--ink-3);opacity:.78}
footer .legal b{color:var(--ink-2);font-weight:700}
footer .legal .mail{display:block;margin-top:4px}

/* ——— адаптивность: узкие телефоны, подписи потока, большие мониторы ——— */
@media (max-width:860px){.pay{padding:0 clamp(8px,5vw,40px)}}
@media (max-width:600px){
  .btn.xl{min-height:56px;padding:0 22px;font-size:16px}
  .hero .cta .btn,.get .cta .btn{width:100%;max-width:380px}
  .pay .cap span{width:84px;white-space:normal;text-align:center;line-height:1.3}
  .get p{font-size:18px}
}
@media (max-width:560px){.nav .logo span{display:none}}
@media (max-width:400px){
  .nav .side .round{display:none}
  .nav .btn.gel{padding:0 16px}
  .lang a{min-width:30px;height:32px;padding:0 7px;font-size:11px}
  .nav{padding-left:10px}
  .btn.xl{padding:0 16px;font-size:15px}
  .btn small{display:none}
}
@media (max-width:330px){.pay .cap span{width:70px}.pay .cap:nth-of-type(2) span{width:auto}}
@media (max-width:300px){.nav .side .btn.gel{display:none}}
/* Вёрстка рассчитана на колонку 1160px; на больших мониторах вся сцена масштабируется целиком. */
@media (min-width:1760px){body{zoom:1.15}}
@media (min-width:2200px){body{zoom:1.35}}
@media (min-width:2800px){body{zoom:1.6}}
@media (min-width:3400px){body{zoom:2}}

@media (prefers-reduced-motion:reduce){html{scroll-behavior:auto}*,*::before,*::after{animation:none!important;transition:none!important}.sea{display:none}}
@media (forced-colors:active){.chrome,.creed li:hover h2{color:CanvasText;background:none;filter:none}.gel,.pearl{background:Canvas;color:CanvasText;border:1px solid CanvasText}.gel::before{display:none}}
</style>
</head>
<body>
<svg width="0" height="0" style="position:absolute" aria-hidden="true"><symbol id="gh" viewBox="0 0 16 16"><path fill="currentColor" d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27s1.36.09 2 .27c1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0 0 16 8c0-4.42-3.58-8-8-8z"/></symbol><symbol id="ptr" viewBox="0 0 24 24"><path d="M5 3l14 10-6.4 1.1L15.4 20l-2.6 1.1-2.8-5.9L5 19.2z" fill="#111827" stroke="#fff" stroke-width="1.8" stroke-linejoin="round"/></symbol></svg>
<div class="rays" aria-hidden="true"></div>
<div class="sea" aria-hidden="true">
  <i style="--l:6%;--s:26px;--t:26s;--d:-4s"></i><i style="--l:19%;--s:12px;--t:19s;--d:-11s"></i><i style="--l:37%;--s:18px;--t:31s;--d:-20s"></i>
  <i style="--l:58%;--s:10px;--t:22s;--d:-7s"></i><i style="--l:74%;--s:30px;--t:34s;--d:-15s"></i><i style="--l:90%;--s:16px;--t:24s;--d:-1s"></i>
</div>

<nav class="nav" aria-label="<?= h(t('nav.label')) ?>">
  <a class="logo" href="#top" aria-label="DODGED"><img src="brand/dodged-mark.svg" alt="" width="36" height="36"><span>dodged<em>.</em></span></a>
  <ul>
    <li><a href="#why"><?= t('nav.why') ?></a></li>
    <li><a href="#ton">TON</a></li>
    <li><a href="#players"><?= t('nav.players') ?></a></li>
    <li><a href="#dev"><?= t('nav.dev') ?></a></li>
    <li><a href="#road"><?= t('nav.road') ?></a></li>
  </ul>
  <div class="side">
    <div class="lang" role="group" aria-label="<?= h(t('nav.lang')) ?>"><?php foreach (array('ru' => 'RU', 'en' => 'EN', 'zh' => '中文') as $code => $name) { ?><a href="?lang=<?= $code ?>" hreflang="<?= $LANGS[$code][0] ?>" lang="<?= $LANGS[$code][0] ?>"<?= $code === $lang ? ' aria-current="true"' : '' ?>><?= $name ?></a><?php } ?></div>
    <a class="btn pearl round" <?= $ghRepo ?> aria-label="<?= h(t('nav.github')) ?>" title="GitHub"><svg width="20" height="20"><use href="#gh"/></svg></a>
    <a class="btn gel" href="#get"><span><?= t('nav.download') ?></span></a>
  </div>
</nav>

<main>
<div class="w">
  <section class="hero" id="top">
    <div>
      <span class="pix">OPEN-SOURCE P2P LAUNCHER ✦ WINDOWS</span>
      <h1><?= t('hero.title') ?></h1>
      <p class="sub"><?= t('hero.sub') ?></p>
      <div class="cta">
        <a class="btn gel xl pulse" href="#get"><svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 4v11 M7 11l5 5 5-5 M5 20h14"/></svg><span><?= t('hero.cta') ?></span></a>
        <a class="btn pearl xl" href="#dev"><span><?= t('hero.publish') ?></span></a>
      </div>
      <div class="badges">
        <a class="badge" href="#ton" aria-label="Powered by TON"><span class="pix">POWERED BY</span><img src="brand/ton.svg" alt="TON" width="85" height="32"></a>
        <a class="badge" <?= $ghRepo ?> aria-label="<?= h(t('hero.oss')) ?>"><span class="pix">OPEN SOURCE</span><svg width="28" height="28"><use href="#gh"/></svg><b>GitHub</b></a>
      </div>
    </div>

    <!-- Сфера со знаком и орбитами. Спутник идёт по эллипсу: нижняя дуга — перед сферой, верхняя — за ней
         (две копии, видна одна). -->
    <svg class="orbit" viewBox="0 0 520 520" aria-hidden="true">
      <defs>
        <radialGradient id="halo"><stop offset="0" stop-color="#5fd0ff" stop-opacity=".5"/><stop offset=".62" stop-color="#5fd0ff" stop-opacity=".1"/><stop offset="1" stop-color="#5fd0ff" stop-opacity="0"/></radialGradient>
        <radialGradient id="glass" cx=".5" cy=".5" r=".5"><stop offset=".72" stop-color="#fff" stop-opacity="0"/><stop offset=".93" stop-color="#bfeaff" stop-opacity=".16"/><stop offset="1" stop-color="#fff" stop-opacity=".5"/></radialGradient>
        <linearGradient id="shine" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".6"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></linearGradient>
        <linearGradient id="ring" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#bfeaff" stop-opacity=".05"/><stop offset=".5" stop-color="#bfeaff" stop-opacity=".7"/><stop offset="1" stop-color="#bfeaff" stop-opacity=".05"/></linearGradient>
        <radialGradient id="pink" cx=".4" cy=".28" r=".8"><stop offset="0" stop-color="#fff"/><stop offset=".3" stop-color="#ffb4e2"/><stop offset="1" stop-color="#b8156f"/></radialGradient>
        <radialGradient id="violet" cx=".4" cy=".28" r=".8"><stop offset="0" stop-color="#fff"/><stop offset=".3" stop-color="#cdb8ff"/><stop offset="1" stop-color="#5a2fc4"/></radialGradient>
        <radialGradient id="floor"><stop offset="0" stop-color="#5fd0ff" stop-opacity=".55"/><stop offset="1" stop-color="#5fd0ff" stop-opacity="0"/></radialGradient>
        <g id="s-gram"><circle r="25" fill="#30a1f5" opacity=".35"/><image href="brand/gram.svg" x="-21" y="-21" width="42" height="42"/></g>
        <circle id="s-pink" r="13" fill="url(#pink)"/>
        <g id="s-ton"><circle r="24" fill="#0098ea" opacity=".35"/><svg x="-20" y="-20" width="40" height="40" viewBox="0 0 100 100"><image href="brand/ton.svg" width="265" height="100"/></svg></g>
        <circle id="s-violet" r="8" fill="url(#violet)"/>
        <path id="o1" d="M495 262A235 64 0 0 1 25 262A235 64 0 0 1 495 262"/>
        <path id="o2" d="M452 262A192 46 0 0 1 68 262A192 46 0 0 1 452 262"/>
      </defs>

      <circle cx="260" cy="262" r="255" fill="url(#halo)"/>
      <ellipse cx="260" cy="492" rx="120" ry="12" fill="url(#floor)"/>

      <!-- за сферой -->
      <g transform="rotate(-16 260 262)">
        <path d="M25 262A235 64 0 0 1 495 262" fill="none" stroke="url(#ring)" stroke-width="1.5"/>
        <g opacity="0"><use href="#s-gram"/><animateMotion dur="18s" repeatCount="indefinite"><mpath href="#o1"/></animateMotion><animate attributeName="opacity" values="0;1" keyTimes="0;.5" calcMode="discrete" dur="18s" repeatCount="indefinite"/></g>
        <g opacity="0"><use href="#s-ton"/><animateMotion dur="18s" begin="-9s" repeatCount="indefinite"><mpath href="#o1"/></animateMotion><animate attributeName="opacity" values="0;1" keyTimes="0;.5" calcMode="discrete" dur="18s" begin="-9s" repeatCount="indefinite"/></g>
      </g>
      <g transform="rotate(22 260 262)">
        <path d="M68 262A192 46 0 0 1 452 262" fill="none" stroke="url(#ring)" stroke-width="1.5"/>
        <g opacity="0"><use href="#s-pink"/><animateMotion dur="13s" begin="-3s" repeatCount="indefinite"><mpath href="#o2"/></animateMotion><animate attributeName="opacity" values="0;1" keyTimes="0;.5" calcMode="discrete" dur="13s" begin="-3s" repeatCount="indefinite"/></g>
        <g opacity="0"><use href="#s-violet"/><animateMotion dur="13s" begin="-9.5s" repeatCount="indefinite"><mpath href="#o2"/></animateMotion><animate attributeName="opacity" values="0;1" keyTimes="0;.5" calcMode="discrete" dur="13s" begin="-9.5s" repeatCount="indefinite"/></g>
      </g>

      <!-- сфера -->
      <g class="core">
        <image href="brand/dodged-mark.svg" x="100" y="102" width="320" height="320"/>
        <circle cx="260" cy="262" r="158" fill="url(#glass)"/>
        <ellipse cx="226" cy="150" rx="78" ry="30" fill="url(#shine)" transform="rotate(-18 226 150)"/>
      </g>

      <!-- перед сферой -->
      <g transform="rotate(-16 260 262)">
        <path d="M495 262A235 64 0 0 1 25 262" fill="none" stroke="url(#ring)" stroke-width="1.5"/>
        <g><use href="#s-gram"/><animateMotion dur="18s" repeatCount="indefinite"><mpath href="#o1"/></animateMotion><animate attributeName="opacity" values="1;0" keyTimes="0;.5" calcMode="discrete" dur="18s" repeatCount="indefinite"/></g>
        <g><use href="#s-ton"/><animateMotion dur="18s" begin="-9s" repeatCount="indefinite"><mpath href="#o1"/></animateMotion><animate attributeName="opacity" values="1;0" keyTimes="0;.5" calcMode="discrete" dur="18s" begin="-9s" repeatCount="indefinite"/></g>
      </g>
      <g transform="rotate(22 260 262)">
        <path d="M452 262A192 46 0 0 1 68 262" fill="none" stroke="url(#ring)" stroke-width="1.5"/>
        <g><use href="#s-pink"/><animateMotion dur="13s" begin="-3s" repeatCount="indefinite"><mpath href="#o2"/></animateMotion><animate attributeName="opacity" values="1;0" keyTimes="0;.5" calcMode="discrete" dur="13s" begin="-3s" repeatCount="indefinite"/></g>
        <g><use href="#s-violet"/><animateMotion dur="13s" begin="-9.5s" repeatCount="indefinite"><mpath href="#o2"/></animateMotion><animate attributeName="opacity" values="1;0" keyTimes="0;.5" calcMode="discrete" dur="13s" begin="-9.5s" repeatCount="indefinite"/></g>
      </g>
    </svg>
  </section>
</div>

<div class="water" aria-hidden="true">
  <svg class="back" style="--t:80s" viewBox="0 0 2880 200" preserveAspectRatio="none"><defs><linearGradient id="wv1" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#6fd6ff" stop-opacity=".12"/><stop offset="1" stop-color="#2f9bff" stop-opacity="0"/></linearGradient></defs><path d="M0 52 Q360 22 720 52 T1440 52 T2160 52 T2880 52 V200H0Z" fill="url(#wv1)"/></svg>
  <svg style="--t:54s" viewBox="0 0 2880 200" preserveAspectRatio="none"><defs><linearGradient id="wv2" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#6fd6ff" stop-opacity=".18"/><stop offset="1" stop-color="#2f9bff" stop-opacity="0"/></linearGradient></defs><path d="M0 64 Q180 42 360 64 T720 64 T1080 64 T1440 64 T1800 64 T2160 64 T2520 64 T2880 64 V200H0Z" fill="url(#wv2)"/></svg>
  <svg style="--t:36s" viewBox="0 0 2880 200" preserveAspectRatio="none"><defs><linearGradient id="wv3" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#6fd6ff" stop-opacity=".30"/><stop offset="1" stop-color="#2f9bff" stop-opacity="0"/></linearGradient></defs>
    <path d="M0 76 Q120 62 240 76 T480 76 T720 76 T960 76 T1200 76 T1440 76 T1680 76 T1920 76 T2160 76 T2400 76 T2640 76 T2880 76 V200H0Z" fill="url(#wv3)"/>
    <path d="M0 76 Q120 62 240 76 T480 76 T720 76 T960 76 T1200 76 T1440 76 T1680 76 T1920 76 T2160 76 T2400 76 T2640 76 T2880 76" fill="none" stroke="#e2f6ff" stroke-opacity=".7" stroke-width="1.5" vector-effect="non-scaling-stroke"/>
  </svg>
</div>

<div class="w">

  <!-- ——— Зачем ——— -->
  <section class="block why" id="why">
    <span class="pix"><?= t('why.tag') ?></span>
    <h2><?= t('why.title') ?></h2>
    <p class="lead"><?= t('why.lead') ?></p>
    <ul class="kinds">
      <li><span class="node" style="--c1:#6ee8a0;--c2:#0d8a52;--e:#0a6a3f"><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 8h14 M14 4l4 4-4 4 M20 16H6 M10 12l-4 4 4 4"/></svg></span><span><?= t('why.ports') ?></span></li>
      <li><span class="node" style="--c1:#b99aff;--c2:#5a2fc4;--e:#44219a"><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 14L4 9l5-5 M4 9h10a6 6 0 0 1 0 12h-3"/></svg></span><span><?= t('why.retro') ?></span></li>
      <li><span class="node" style="--c1:#5fc2ff;--c2:#0a4fb0;--e:#0b5bb5"><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 11a3 3 0 1 0 0-6 3 3 0 0 0 0 6z M3 20a6 6 0 0 1 12 0 M16.5 5.2a3 3 0 0 1 0 5.6 M17.5 14.6A6 6 0 0 1 21 20"/></svg></span><span><?= t('why.mp') ?></span></li>
      <li><span class="node" style="--c1:#ffb066;--c2:#d9480f;--e:#a8380b"><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 7h8 M18 7h2 M4 17h2 M12 17h8 M15 9.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5z M9 19.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5z"/></svg></span><span><?= t('why.mods') ?></span></li>
      <li><span class="node" style="--c1:#ff8fd2;--c2:#b8156f;--e:#8f1056"><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 20s-7-4.4-7-10a4 4 0 0 1 7-2.6A4 4 0 0 1 19 10c0 5.6-7 10-7 10z"/></svg></span><span><?= t('why.fan') ?></span></li>
    </ul>
    <p class="free"><?= t('why.free') ?></p>
  </section>

  <!-- ——— Манифест ——— -->
  <section class="block">
    <ol class="creed">
      <li><span class="pix">01</span><h2><?= t('creed.1.t') ?></h2><p><?= t('creed.1.p') ?></p></li>
      <li><span class="pix">02</span><h2><?= t('creed.2.t') ?></h2><p><?= t('creed.2.p') ?></p></li>
      <li><span class="pix">03</span><h2><?= t('creed.3.t') ?></h2><p><?= t('creed.3.p') ?></p></li>
      <li><span class="pix">04</span><h2><?= t('creed.4.t') ?></h2><p><?= t('creed.4.p') ?></p></li>
    </ol>
  </section>

  <!-- ——— TON ——— -->
  <section class="block ton" id="ton">
    <h2><?= t('ton.title') ?></h2>
    <p class="lead"><?= t('ton.lead') ?></p>
    <div class="pay">
      <span class="node" style="--c1:#5fc2ff;--c2:#0a4fb0"><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M7 8h10a4 4 0 0 1 4 4.5l-.7 3.2a2.5 2.5 0 0 1-4.3 1.1L14 15h-4l-2 1.8a2.5 2.5 0 0 1-4.3-1.1L3 12.5A4 4 0 0 1 7 8z M8 10.5v3 M6.5 12h3 M15.5 11.5h.01 M17.5 13.5h.01"/></svg></span>
      <span class="pipe" aria-hidden="true"></span>
      <span class="coin" aria-hidden="true"><span class="ripple"></span><span class="ripple" style="--d:-1.5s"></span><span class="ripple" style="--d:-3s"></span><img src="brand/gram.svg" alt="" width="180" height="180"></span>
      <span class="pipe" aria-hidden="true" style="--d:-1.2s"></span>
      <span class="node" style="--c1:#ffb4e2;--c2:#b8156f;--e:#8f1056"><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 6l-6 6 6 6 M16 6l6 6-6 6 M14 4l-4 16"/></svg></span>
      <div class="cap"><b><?= t('ton.player') ?></b><span><?= t('ton.player.cap') ?></span></div>
      <div class="cap"><b class="chrome">0</b><span><?= t('ton.zero.cap') ?></span></div>
      <div class="cap"><b class="chrome">85%+</b><span><?= t('ton.share.cap') ?></span></div>
    </div>
    <!-- Адреса mainnet редакции 15 — из spec/families/dodged-open-1/mainnet.json (STORE — storeRoot, TREASURY — treasury, BOARD — board.address, USDRATE — usdRate.address); сверяет tools/check_docs.py (docs/mainnet-state.md). -->
    <details class="fold">
      <summary><?= t('ton.contracts') ?></summary>
      <div class="sums">
        <div class="sum"><span class="pix">STORE</span><code>0:5bd7ed1b95a4eb1968607905e146a3124b601548b221ae7c3aa94dd25366207c</code><button class="copy" type="button"><?= t('ui.copy') ?></button><a class="copy" href="https://tonviewer.com/0:5bd7ed1b95a4eb1968607905e146a3124b601548b221ae7c3aa94dd25366207c" target="_blank" rel="noopener" aria-label="<?= h(t('ton.explorer.store')) ?>">↗</a></div>
        <div class="sum"><span class="pix">TREASURY</span><code>0:1c35db7f8bf94eac148289c2d392ce649c47161b428b7cc30c72926114730426</code><button class="copy" type="button"><?= t('ui.copy') ?></button><a class="copy" href="https://tonviewer.com/0:1c35db7f8bf94eac148289c2d392ce649c47161b428b7cc30c72926114730426" target="_blank" rel="noopener" aria-label="<?= h(t('ton.explorer.treasury')) ?>">↗</a></div>
        <div class="sum"><span class="pix">BOARD</span><code>0:4ce8ab2ce6607b84faa3bf7e3e98e994011d923f3c1d5b22a79b33c011597b45</code><button class="copy" type="button"><?= t('ui.copy') ?></button><a class="copy" href="https://tonviewer.com/0:4ce8ab2ce6607b84faa3bf7e3e98e994011d923f3c1d5b22a79b33c011597b45" target="_blank" rel="noopener" aria-label="<?= h(t('ton.explorer.board')) ?>">↗</a></div>
        <div class="sum"><span class="pix">USDRATE</span><code>0:530d2b763acf8195df060028f76c98fcb254d01c1c86b4636384c06b2071ebaf</code><button class="copy" type="button"><?= t('ui.copy') ?></button><a class="copy" href="https://tonviewer.com/0:530d2b763acf8195df060028f76c98fcb254d01c1c86b4636384c06b2071ebaf" target="_blank" rel="noopener" aria-label="<?= h(t('ton.explorer.rate')) ?>">↗</a></div>
      </div>
    </details>
  </section>

  <!-- ——— Игрокам | Разработчикам ——— -->
  <section class="block duo">
    <div id="players">
      <span class="pix"><?= t('players.tag') ?></span>
      <h2><?= t('players.title') ?></h2>
      <ul>
        <li><div><?= t('players.1') ?></div></li>
        <li><div><?= t('players.2') ?></div></li>
        <li><div><?= t('players.3') ?></div></li>
        <li><div><?= t('players.4') ?></div></li>
      </ul>
    </div>
    <span class="rule" aria-hidden="true"></span>
    <div class="dev" id="dev">
      <span class="pix" style="color:var(--hot)"><?= t('dev.tag') ?></span>
      <h2><?= t('dev.title') ?></h2>
      <ul>
        <li><div><?= t('dev.1') ?></div></li>
        <li><div><?= t('dev.2') ?></div></li>
        <li><div><?= t('dev.3') ?></div></li>
        <li><div><?= t('dev.4') ?></div></li>
      </ul>
    </div>
  </section>

  <!-- ——— Дорожная карта ——— -->
  <section class="block road" id="road">
    <span class="pix">ROADMAP</span>
    <h2><?= t('road.title') ?></h2>
    <ol class="steps">
      <li class="done"><span class="node" style="--c1:#5fc2ff;--c2:#0a4fb0;--e:#0b5bb5" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 3h6 M10 3v6l-5.5 9.5A1.7 1.7 0 0 0 6 21h12a1.7 1.7 0 0 0 1.5-2.5L14 9V3 M7.5 15h9"/></svg></span><span class="pipe" aria-hidden="true"></span><span class="pix"><?= t('road.1.s') ?></span><h3><?= t('road.1.t') ?></h3><p><?= t('road.1.p') ?></p></li>
      <li class="now"><span class="node" style="--c1:#5fc2ff;--c2:#0a4fb0;--e:#0b5bb5" aria-hidden="true"><span class="ring"></span><span class="ring" style="--d:-2.4s"></span><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 15l-3-3 M9 12c1.5-4.5 5-8 11-9-1 6-4.5 9.5-9 11 M9 12H5l2.5-3.5H12 M12 15v4l3.5-2.5V12 M6 16c-1.4.6-2.3 2.4-2.5 4.5 2.1-.2 3.9-1.1 4.5-2.5"/></svg></span><span class="pipe" aria-hidden="true"></span><span class="pix"><?= t('road.2.s') ?></span><h3><?= t('road.2.t') ?></h3><p><?= t('road.2.p') ?></p></li>
      <li><span class="node" style="--c1:#ff8fd2;--c2:#b8156f;--e:#8f1056" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l8 3v6c0 4.5-3.4 8.2-8 9-4.6-.8-8-4.5-8-9V6z M8.5 12l2.5 2.5 4.5-5"/></svg></span><span class="pipe" style="--d:-1.2s" aria-hidden="true"></span><span class="pix"><?= t('road.3.s') ?></span><h3><?= t('road.3.t') ?></h3><p><?= t('road.3.p') ?></p></li>
      <li><span class="node" style="--c1:#b99aff;--c2:#5a2fc4;--e:#44219a" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="5" r="2.2"/><circle cx="5" cy="18" r="2.2"/><circle cx="19" cy="18" r="2.2"/><path d="M10.9 7l-4.8 9 M13.1 7l4.8 9 M7.2 18h9.6"/></svg></span><span class="pix"><?= t('road.4.s') ?></span><h3><?= t('road.4.t') ?></h3><p><?= t('road.4.p') ?></p></li>
    </ol>
  </section>

  <!-- ——— Скачать ——— -->
  <section class="block get" id="get">
    <span class="meta pix">v<?= h($build['version']) ?> ✦ WINDOWS 10/11 x64</span>
    <h2><?= t('get.title') ?></h2>
    <p><?= t('get.sub') ?></p>
    <div class="cta">
      <a class="btn gel xl pulse" href="<?= h($build['file']) ?>" download data-dl><svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 4v11 M7 11l5 5 5-5 M5 20h14"/></svg><span><?= t('get.cta') ?></span><small><?= $mb ?> <span><?= t('ui.mb') ?></span></small></a>
<?php if ($GITHUB !== '') { ?>      <a class="btn pearl xl" <?= $ghRelease ?>><svg width="20" height="20" aria-hidden="true"><use href="#gh"/></svg><span><?= t('get.gh') ?></span></a>
<?php } ?>
    </div>
    <!-- Проверки файла по SHA-256: адреса — $scans в site.php; логотипы — brand/scans/ (источники — brand/SCANS-SOURCES.txt). -->
    <div class="scan" role="list" aria-label="<?= h(t('scan.title')) ?>">
      <span class="pix">SCANNED BY</span>
<?php foreach (array(
  array('vt', 'VirusTotal', 'virustotal', 16, 89),
  array('ha', 'Hybrid Analysis', 'hybrid-analysis', 18, 146),
  array('md', 'OPSWAT MetaDefender', 'opswat', 15, 101),
  array('kt', 'Kaspersky OpenTIP', 'kaspersky', 16, 82),
) as $s) { $label = str_replace('{name}', $s[1], t('scan.report')); ?>
      <a role="listitem" href="<?= h($scans[$s[0]]) ?>" target="_blank" rel="noopener" title="<?= h($label) ?>" aria-label="<?= h($label) ?>"><img src="brand/scans/<?= $s[2] ?>.svg" alt="<?= h($s[1]) ?>" width="<?= $s[4] ?>" height="<?= $s[3] ?>" style="--h:<?= $s[3] ?>px" loading="lazy"></a>
<?php } ?>
    </div>
    <p class="caution" role="note"><?= t('get.caution') ?></p>
    <!-- Хеши свёрнуты по умолчанию: для тех, кто сверяет файл сам. -->
    <details class="fold">
      <summary><?= t('get.checksums') ?></summary>
      <div class="sums">
        <div class="sum"><span class="pix">SHA-256</span><code><?= h($build['sha256']) ?></code><button class="copy" type="button"><?= t('ui.copy') ?></button></div>
        <div class="sum"><span class="pix">BLAKE3</span><code><?= h($build['blake3']) ?></code><button class="copy" type="button"><?= t('ui.copy') ?></button></div>
      </div>
    </details>
  </section>
</div>
</main>

<div class="w">
  <footer>
    <div class="foot">
      <span class="pix" style="color:inherit">DODGED ✦ OPEN-SOURCE P2P CLIENT</span>
      <div class="badges">
        <a class="badge" href="#ton"><span class="pix">POWERED BY</span><img src="brand/ton.svg" alt="TON" width="69" height="26"></a>
        <a class="badge" <?= $ghRepo ?>><svg width="22" height="22" aria-hidden="true"><use href="#gh"/></svg><b>GitHub</b></a>
      </div>
      <span><?= t('foot.license') ?></span>
    </div>
    <div class="legal">
      <p><?= t('legal.1') ?></p>
      <p><span><?= t('legal.2') ?></span><?php if ($LEGAL !== '') { ?><span class="mail"><span><?= t('legal.mail') ?></span> <a href="mailto:<?= h($LEGAL) ?>"><?= h($LEGAL) ?></a></span><?php } ?></p>
      <p><?= t('legal.3') ?></p>
      <p><?= t('legal.4') ?></p>
    </div>
  </footer>
</div>

<div class="dlm" id="dlm" role="dialog" aria-modal="true" aria-labelledby="dlm-t" hidden>
  <div class="dlm-card">
    <button class="dlm-x" type="button" data-dl-close aria-label="<?= h(t('dl.close')) ?>"><svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M6 6l12 12 M18 6L6 18"/></svg></button>
    <div class="dlm-head">
      <span class="dlm-ico" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v13 M6.5 13l5.5 5.5 5.5-5.5"/></svg></span>
      <h2 id="dlm-t"><?= t('dl.title') ?></h2>
    </div>
    <p class="dlm-sub"><?= t('dl.sub') ?></p>

    <div class="dlm-grid">
      <div class="dlm-step">
        <div class="dlm-shot shot-dl" aria-hidden="true">
          <div class="sh-bar"><span><?= t('dl.m.downloads') ?></span><span class="sh-bar-ico"><svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"><path d="M2 4h4l1.5 1.5H14v7.5H2z"/></svg><svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L14 14"/></svg><span>···</span></span></div>
          <div class="sh-card">
            <div>
              <div class="sh-t"><?= t('dl.m.trust') ?></div>
              <div class="sh-p"><?= t('dl.m.warn') ?></div>
              <div class="sh-meta"><?= t('dl.m.name') ?> <?= h($build['file']) ?><br><?= t('dl.m.pub') ?> <?= t('dl.m.unknown') ?></div>
            </div>
            <div class="sh-acts">
              <span class="sh-keep"><?= t('dl.m.keep') ?><svg class="sh-ptr"><use href="#ptr"/></svg></span>
              <span class="sh-cancel"><?= t('dl.m.cancel') ?></span>
              <span class="sh-del"><span><?= t('dl.m.delete') ?></span><span class="sh-chev">▾</span></span>
            </div>
          </div>
        </div>
        <div class="dlm-cap"><span class="dlm-num">1</span><span><?= t('dl.s1') ?></span></div>
      </div>

      <div class="dlm-step">
        <div class="dlm-shot shot-open" aria-hidden="true">
          <div class="sh-tile">
            <svg width="26" height="26" viewBox="0 0 24 24" fill="none" stroke="#5fd0ff" stroke-width="1.8" stroke-linejoin="round"><path d="M3 5.5l8-1.2v7.2H3z M12.5 4.1L21 3v8.5h-8.5z M3 13h8v7.2l-8-1.2z M12.5 13H21v8.5l-8.5-1.1z"/></svg>
            <svg class="sh-ptr"><use href="#ptr"/></svg>
          </div>
          <span class="sh-fn"><?= h($build['file']) ?></span>
        </div>
        <div class="dlm-cap"><span class="dlm-num">2</span><span><?= t('dl.s2') ?></span></div>
      </div>

      <div class="dlm-step">
        <div class="dlm-shot shot-ss" aria-hidden="true">
          <div>
            <div class="ss-h"><?= t('dl.m.ss.title') ?></div>
            <div class="ss-p"><?= t('dl.m.ss.body') ?></div>
            <span class="ss-more"><?= t('dl.m.ss.more') ?><svg class="sh-ptr"><use href="#ptr"/></svg></span>
          </div>
          <div class="ss-acts"><span class="ss-btn"><?= t('dl.m.ss.dont') ?></span></div>
        </div>
        <div class="dlm-cap"><span class="dlm-num">3</span><span><?= t('dl.s3') ?></span></div>
      </div>

      <div class="dlm-step">
        <div class="dlm-shot shot-ss" aria-hidden="true">
          <div>
            <div class="ss-h"><?= t('dl.m.ss.title') ?></div>
            <div class="ss-meta"><?= t('dl.m.ss.app') ?> <?= h($build['file']) ?><br><?= t('dl.m.pub') ?> <?= t('dl.m.unknown') ?></div>
          </div>
          <div class="ss-acts">
            <span class="ss-btn hl"><?= t('dl.m.ss.run') ?><svg class="sh-ptr"><use href="#ptr"/></svg></span>
            <span class="ss-btn"><?= t('dl.m.ss.dont') ?></span>
          </div>
        </div>
        <div class="dlm-cap"><span class="dlm-num">4</span><span><?= t('dl.s4') ?></span></div>
      </div>
    </div>

    <div class="dlm-notes">
      <p><?= t('dl.note1') ?></p>
      <p><?= t('dl.note2') ?></p>
    </div>

    <div class="dlm-foot">
      <a class="dlm-retry" href="<?= h($build['file']) ?>" download><?= t('dl.retry') ?></a>
      <button class="btn gel dlm-done" type="button" data-dl-close><span><?= t('dl.done') ?></span></button>
    </div>
  </div>
</div>

<script>
(function () {
  var COPY = <?= json_encode(array(t('ui.copy'), t('ui.copied')), $J) ?>;

  // Копирование: буфер обмена есть только на https и localhost; на http — через скрытое поле.
  function copyText(s) {
    if (navigator.clipboard && window.isSecureContext) return navigator.clipboard.writeText(s);
    return new Promise(function (ok, fail) {
      var ta = document.createElement("textarea"), done = false;
      ta.value = s; ta.setAttribute("readonly", ""); ta.style.position = "fixed"; ta.style.opacity = "0";
      document.body.appendChild(ta); ta.select();
      try { done = document.execCommand("copy"); } catch (e) {}
      document.body.removeChild(ta);
      if (done) ok(); else fail();
    });
  }

  // Только кнопки: ссылки «↗» в обозреватель с тем же видом не копируют.
  document.querySelectorAll("button.copy").forEach(function (btn) {
    btn.addEventListener("click", function () {
      copyText(btn.parentNode.querySelector("code").textContent.trim()).then(function () {
        btn.textContent = COPY[1]; btn.classList.add("done");
        setTimeout(function () { btn.textContent = COPY[0]; btn.classList.remove("done"); }, 1400);
      }, function () {});
    });
  });

  // Модальное окно инструкции: открывается при нажатии на скачивание dodged.exe.
  // Фокус возвращается на кнопку только при работе с клавиатуры: после клика мышью вокруг кнопки не остаётся рамки.
  var dlm = document.getElementById("dlm"), opener = null;
  function openDlm(src, byKeyboard) {
    if (!dlm) return;
    opener = byKeyboard ? src : null;
    dlm.hidden = false;
    document.body.style.overflow = "hidden";
    var done = dlm.querySelector(".dlm-done");
    if (done && byKeyboard) done.focus();
  }
  function closeDlm() {
    if (!dlm || dlm.hidden) return;
    dlm.hidden = true;
    document.body.style.overflow = "";
    if (opener && opener.focus) opener.focus(); else if (document.activeElement) document.activeElement.blur();
  }
  document.querySelectorAll("a[data-dl]").forEach(function (a) {
    a.addEventListener("click", function (e) {
      if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
      openDlm(a, e.detail === 0);
      if (e.detail !== 0) a.blur();
    });
  });
  if (dlm) {
    dlm.addEventListener("click", function (e) { if (e.target === dlm) closeDlm(); });
    dlm.querySelectorAll("[data-dl-close]").forEach(function (b) { b.addEventListener("click", closeDlm); });
    document.addEventListener("keydown", function (e) { if (e.key === "Escape" && !dlm.hidden) closeDlm(); });
  }

  // Орбиты — SMIL: при «меньше движения» останавливаются.
  var still = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (still) document.querySelector(".orbit").pauseAnimations();

  // Ссылки на разделы: раздел встаёт под меню целиком — короткий по центру свободного места,
  // длинный — началом сразу под меню. Отступ сверху у раздела (воздух между блоками) в расчёт не входит.
  var nav = document.querySelector(".nav");
  function sectionOf(id) {
    var el = id && document.getElementById(id);
    return el ? (el.closest("section") || el) : null;
  }
  function targetTop(sec) {
    var r = sec.getBoundingClientRect();
    var pad = parseFloat(getComputedStyle(sec).paddingTop) || 0;
    var top = r.top + pad, h = r.height - pad;
    var under = (nav ? nav.getBoundingClientRect().bottom : 0) + 20;
    var room = window.innerHeight - under - 20;
    var y = window.scrollY + top - under - (h < room ? Math.min((room - h) / 2, 80) : 0);
    var max = document.documentElement.scrollHeight - window.innerHeight;
    return Math.max(0, Math.min(y, max));
  }
  function go(id, smooth) {
    var sec = sectionOf(id);
    if (!sec) return false;
    window.scrollTo({ top: targetTop(sec), behavior: smooth && !still ? "smooth" : "auto" });
    return true;
  }
  document.querySelectorAll('a[href^="#"]').forEach(function (a) {
    var id = a.getAttribute("href").slice(1);
    if (!id || a.hasAttribute("data-dl")) return;
    a.addEventListener("click", function (e) {
      if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
      if (id === "top") { e.preventDefault(); window.scrollTo({ top: 0, behavior: still ? "auto" : "smooth" }); history.replaceState(null, "", location.pathname + location.search); return; }
      if (go(id, true)) { e.preventDefault(); history.replaceState(null, "", "#" + id); if (e.detail !== 0) a.blur(); }
    });
  });
  if (location.hash.length > 1) window.addEventListener("load", function () { go(location.hash.slice(1), false); });

  // Текущий раздел подсвечен в меню.
  var links = Array.prototype.slice.call(document.querySelectorAll('.nav ul a[href^="#"]'));
  var ticking = false;
  function mark() {
    ticking = false;
    var line = window.innerHeight * 0.45, current = null;
    links.some(function (a) {  // первая ссылка раздела, который пересекает линию на 45 % высоты окна
      var sec = sectionOf(a.getAttribute("href").slice(1));
      if (!sec) return false;
      var r = sec.getBoundingClientRect(), pad = parseFloat(getComputedStyle(sec).paddingTop) || 0;
      if (r.top + pad <= line && r.bottom > line) { current = a; return true; }
      return false;
    });
    links.forEach(function (a) { if (a === current) a.setAttribute("aria-current", "true"); else a.removeAttribute("aria-current"); });
  }
  window.addEventListener("scroll", function () { if (!ticking) { ticking = true; requestAnimationFrame(mark); } }, { passive: true });
  mark();
})();
</script>
</body>
</html>
