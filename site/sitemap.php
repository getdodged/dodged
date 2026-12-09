<?php
// Карта сайта: одна страница на трёх языках, у каждого адреса — все языковые версии (hreflang).
require __DIR__ . '/site.php';
header('Content-Type: application/xml; charset=utf-8');
$urls = array('' => $SITE);
foreach ($LANGS as $code => $l) $urls[$code] = $SITE . '?lang=' . $code;
echo '<?xml version="1.0" encoding="UTF-8"?>', "\n";
?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">
<?php foreach ($urls as $url) { ?>
  <url>
    <loc><?= h($url) ?></loc>
    <lastmod><?= gmdate('Y-m-d', $updated) ?></lastmod>
<?php foreach ($LANGS as $code => $l) { ?>
    <xhtml:link rel="alternate" hreflang="<?= $l[0] ?>" href="<?= h($urls[$code]) ?>"/>
<?php } ?>
    <xhtml:link rel="alternate" hreflang="x-default" href="<?= h($SITE) ?>"/>
  </url>
<?php } ?>
</urlset>
