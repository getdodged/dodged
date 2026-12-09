<?php
// Общее для index.php и sitemap.php: настройки, язык, тексты, сборка. Ничего не выводит.

// ——— Настройки: всё, что меняют при выкладке, — здесь ———
$SITE   = 'https://getdodged.com/';  // адрес сайта со слешем в конце, например https://dodged.example/ ; пусто — из запроса
$GITHUB = 'https://github.com/getdodged/dodged';  // репозиторий, например https://github.com/owner/dodged ; пусто — кнопки GitHub ведут к «Скачать»
$LEGAL  = '';  // адрес для уведомлений правообладателей; пусто — строки с адресом нет

function h($s) { return htmlspecialchars((string)$s, ENT_QUOTES, 'UTF-8'); }

// Абсолютный адрес нужен canonical, hreflang и превью ссылок; без настройки — из запроса, хост только из допустимых символов.
if ($SITE === '') {
  $host  = preg_replace('/[^A-Za-z0-9.\-:\[\]]/', '', isset($_SERVER['HTTP_HOST']) ? $_SERVER['HTTP_HOST'] : '');
  $https = (!empty($_SERVER['HTTPS']) && $_SERVER['HTTPS'] !== 'off')
        || (isset($_SERVER['HTTP_X_FORWARDED_PROTO']) && strtolower($_SERVER['HTTP_X_FORWARDED_PROTO']) === 'https');
  $dir   = rtrim(str_replace('\\', '/', dirname(isset($_SERVER['SCRIPT_NAME']) ? $_SERVER['SCRIPT_NAME'] : '/')), '/');
  $SITE  = ($https ? 'https' : 'http') . '://' . ($host !== '' ? $host : 'localhost') . $dir . '/';
}

// Языки: код в адресе => код для lang/hreflang и Open Graph.
$LANGS = array('ru' => array('ru', 'ru_RU'), 'en' => array('en', 'en_US'), 'zh' => array('zh-CN', 'zh_CN'));

// Язык страницы: ?lang= ; без него — первый язык браузера (ru/uk/be/kk — русский, zh — китайский), иначе английский.
// Роботы обычно языка не шлют и видят английский — это x-default.
$langParam = isset($_GET['lang']) && is_string($_GET['lang']) && isset($LANGS[$_GET['lang']]) ? $_GET['lang'] : '';
$lang = $langParam;
if ($lang === '') {
  $first = strtolower(trim(strtok(isset($_SERVER['HTTP_ACCEPT_LANGUAGE']) ? $_SERVER['HTTP_ACCEPT_LANGUAGE'] : '', ',;')));
  $lang = preg_match('/^(ru|uk|be|kk)\b/', $first) ? 'ru' : (preg_match('/^zh\b/', $first) ? 'zh' : 'en');
}
$canonical = $SITE . ($langParam !== '' ? '?lang=' . $langParam : '');

// GitHub: атрибуты ссылок «репозиторий» и «релиз»; в текстах — метка {gh}.
$ghRepo    = $GITHUB !== '' ? 'href="' . h($GITHUB) . '" target="_blank" rel="noopener"' : 'href="#get"';
$ghRelease = $GITHUB !== '' ? 'href="' . h(rtrim($GITHUB, '/') . '/releases/latest') . '" target="_blank" rel="noopener"' : 'href="#get"';

// Тексты всех языков — i18n.json; нет строки в языке — русская. Строки — разметка автора, выводятся как есть.
$T = json_decode((string)file_get_contents(__DIR__ . '/i18n.json'), true);
function t($k) {
  global $T, $lang, $ghRepo, $build, $vtHref;
  $s = isset($T[$lang][$k]) ? $T[$lang][$k] : $T['ru'][$k];
  return str_replace(array('{gh}', '{file}', '{vt}'), array($ghRepo, h($build['file']), $vtHref), $s);
}

// Сборка: build.json рядом со страницей (из dist-<версия>/); нет файла или он битый — значения поставки 0.1.27.
$build = array('version' => '0.1.27', 'file' => 'dodged.exe', 'bytes' => 35538432,
  'sha256' => '71aebe57fa2119c100d790f0bcdd94c7af15cc7a7c16d51978360636060f39cd',
  'blake3' => '627512440045468154252cf8c3923659e6d0fc4d3d9b0ae9cfe5635a18bd6f02');
$json = is_file(__DIR__ . '/build.json') ? json_decode((string)file_get_contents(__DIR__ . '/build.json'), true) : null;
if (is_array($json) && isset($json['version'], $json['executable']) && is_array($json['executable'])) {
  $x = $json['executable'];
  if (preg_match('/^[0-9A-Za-z.\-+]{1,32}$/', (string)$json['version'])
      && isset($x['file'], $x['bytes'], $x['sha256'], $x['blake3'])
      && preg_match('/^[A-Za-z0-9._\-]{1,64}\.exe$/', (string)$x['file'])
      && is_int($x['bytes']) && $x['bytes'] > 0
      && preg_match('/^[0-9a-f]{64}$/', (string)$x['sha256']) && preg_match('/^[0-9a-f]{64}$/', (string)$x['blake3'])) {
    $build = array('version' => $json['version'], 'file' => $x['file'], 'bytes' => $x['bytes'], 'sha256' => $x['sha256'], 'blake3' => $x['blake3']);
  }
}
// Независимые проверки файла по SHA-256: отчёт открывается, только если файл уже загружали в сервис.
$scans = array(
  'vt' => 'https://www.virustotal.com/gui/file/' . $build['sha256'],
  'ha' => 'https://hybrid-analysis.com/sample/' . $build['sha256'],
  'md' => 'https://metadefender.com/results/hash/' . strtoupper($build['sha256']) . '/overview',
  'kt' => 'https://opentip.kaspersky.com/' . strtoupper($build['sha256']) . '/',
);
$vtHref = 'href="' . h($scans['vt']) . '" target="_blank" rel="noopener"';
$mb = max(1, (int)round($build['bytes'] / 1048576));

// Дата последней правки содержимого — для sitemap.
$updated = max(filemtime(__DIR__ . '/site.php'), filemtime(__DIR__ . '/index.php'), filemtime(__DIR__ . '/i18n.json'), is_file(__DIR__ . '/build.json') ? filemtime(__DIR__ . '/build.json') : 0);
