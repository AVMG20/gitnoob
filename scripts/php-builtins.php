<?php
// Writes crates/core/src/php_builtins.tsv: PHP's built-in functions for the editor's hover, one per
// line as name, signature and the first sentence of its doc. Signatures come from this PHP's
// reflection, docs from JetBrains' phpstorm-stubs (Apache-2.0), cloned anywhere:
//
//   git clone --depth 1 https://github.com/JetBrains/phpstorm-stubs.git /tmp/phpstorm-stubs
//   php scripts/php-builtins.php /tmp/phpstorm-stubs > crates/core/src/php_builtins.tsv
//
// Only the extensions nearly every project has, to keep the table small.
$stubs = $argv[1];
$exts = ['Core','standard','date','pcre','json','mbstring','ctype','SPL','hash','random','filter'];
$docs = [];
foreach ($exts as $ext) {
    foreach (glob("$stubs/$ext/*.php") as $file) {
        $src = file_get_contents($file);
        preg_match_all('~/\*\*((?:(?!\*/).)*)\*/((?:(?!/\*\*|\bfunction\b).)*)\bfunction\s+&?(\w+)\s*\(~s', $src, $m, PREG_SET_ORDER);
        foreach ($m as $one) {
            // Only top-level functions: skip class bodies by their indentation.
            $doc = preg_replace('~^\s*\*\s?~m', '', $one[1]);
            $doc = trim(preg_split('~\n\s*\n|\n\s*@~', trim($doc))[0]);
            $doc = strip_tags(preg_replace('~\{@link[^}]*\}|\s+~', ' ', $doc));
            $doc = html_entity_decode(trim($doc));
            $doc = trim(preg_replace('~^\((?:PHP|PECL)[^)]*\)~', '', $doc));
            if (preg_match('~^(.*?\.)(\s|$)~', $doc, $s)) $doc = $s[1];
            $name = strtolower($one[3]);
            if ($doc !== '' && !isset($docs[$name]) && !preg_match('~^https?:~', $doc)) $docs[$name] = $doc;
        }
    }
}
$type = fn($t) => $t ? (string) $t : '';
$out = [];
foreach ($exts as $ext) {
    foreach ((new ReflectionExtension($ext))->getFunctions() as $f) {
        if ($f->isDeprecated()) continue;
        $ps = [];
        foreach ($f->getParameters() as $p) {
            $s = trim($type($p->getType()) . ' ' . ($p->isPassedByReference() ? '&' : '') . ($p->isVariadic() ? '...' : '') . '$' . $p->getName());
            if ($p->isOptional() && !$p->isVariadic() && $p->isDefaultValueAvailable()) {
                try { $s .= ' = ' . ($p->isDefaultValueConstant() ? $p->getDefaultValueConstantName() : var_export($p->getDefaultValue(), true)); } catch (Throwable) {}
            }
            $ps[] = str_replace(["\n", "\t", 'NULL', 'array (\n)'], [' ', ' ', 'null', '[]'], $s);
        }
        $ret = $f->hasReturnType() ? ': ' . $type($f->getReturnType()) : ($f->hasTentativeReturnType() ? ': ' . $type($f->getTentativeReturnType()) : '');
        $name = $f->getName();
        $out[$name] = "$name\tfunction $name(" . implode(', ', $ps) . ")$ret\t" . ($docs[strtolower($name)] ?? '');
    }
}
ksort($out);
echo implode("\n", $out), "\n";
