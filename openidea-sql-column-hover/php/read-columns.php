<?php

declare(strict_types=1);

$file = $argv[1] ?? '';
$mode = $argv[2] ?? 'list';
$key = $argv[3] ?? '';
$schemasArg = $argv[4] ?? '';

if ($file === '' || !is_file($file)) {
    fwrite(STDERR, "找不到配置文件: {$file}\n");
    exit(1);
}

include $file;

if (!isset($config['pdo']) || !is_array($config['pdo'])) {
    fwrite(STDERR, "配置文件中没有 \$config['pdo']\n");
    exit(1);
}

if ($mode === 'list') {
    $out = [];
    foreach ($config['pdo'] as $name => $item) {
        if (!is_array($item)) {
            continue;
        }
        $out[] = [
            'key' => (string) $name,
            'host' => (string) ($item['host'] ?? ''),
            'engine' => (string) ($item['engine'] ?? ''),
            'database' => (string) ($item['database'] ?? ''),
        ];
    }
    echo json_encode($out, JSON_UNESCAPED_UNICODE);
    exit(0);
}

if (!isset($config['pdo'][$key]) || !is_array($config['pdo'][$key])) {
    fwrite(STDERR, "未找到连接: {$key}\n");
    exit(1);
}

$item = $config['pdo'][$key];
$engine = (string) ($item['engine'] ?? 'mysql');
if ($engine !== '' && $engine !== 'mysql') {
    fwrite(STDERR, "连接 {$key} 不是 MySQL（{$engine}）\n");
    exit(1);
}

$host = (string) ($item['host'] ?? '');
$user = (string) ($item['username'] ?? $item['user'] ?? '');
$password = (string) ($item['password'] ?? '');
$database = (string) ($item['database'] ?? '');
$port = (int) ($item['port'] ?? 3306);
if ($host === '' || $user === '') {
    fwrite(STDERR, "连接 {$key} 缺少主机或用户名\n");
    exit(1);
}

$schemas = array_values(array_filter(array_map('trim', explode(',', $schemasArg)), static function ($schema) {
    return $schema !== '';
}));
if ($schemas === []) {
    fwrite(STDERR, "请至少配置一个架构\n");
    exit(1);
}

$options = [
    PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
    PDO::ATTR_DEFAULT_FETCH_MODE => PDO::FETCH_ASSOC,
];
if (defined('PDO::MYSQL_ATTR_CONNECT_TIMEOUT')) {
    $options[PDO::MYSQL_ATTR_CONNECT_TIMEOUT] = 15;
}

$dsn = "mysql:host={$host};port={$port};charset=utf8mb4";
if ($database !== '') {
    $dsn .= ";dbname={$database}";
}

$pdo = new PDO($dsn, $user, $password, $options);
$marks = implode(',', array_fill(0, count($schemas), '?'));

$tableSql = "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_COMMENT, CREATE_OPTIONS
        FROM information_schema.TABLES
        WHERE TABLE_TYPE = 'BASE TABLE' AND TABLE_SCHEMA IN ({$marks})
        ORDER BY TABLE_SCHEMA, TABLE_NAME";
$tableStatement = $pdo->prepare($tableSql);
$tableStatement->execute($schemas);

$count = 0;
while ($row = $tableStatement->fetch()) {
    echo json_encode([
        'kind' => 'table',
        'schema' => (string) $row['TABLE_SCHEMA'],
        'table' => (string) $row['TABLE_NAME'],
        'comment' => (string) ($row['TABLE_COMMENT'] ?? ''),
        'create_options' => (string) ($row['CREATE_OPTIONS'] ?? ''),
    ], JSON_UNESCAPED_UNICODE), "\n";
    $count++;
}

$columnSql = "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, ORDINAL_POSITION, COLUMN_TYPE,
            IS_NULLABLE, COLUMN_DEFAULT, COLUMN_KEY, EXTRA, COLUMN_COMMENT
        FROM information_schema.COLUMNS
        WHERE TABLE_SCHEMA IN ({$marks})
        ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION";
$statement = $pdo->prepare($columnSql);
$statement->execute($schemas);

while ($row = $statement->fetch()) {
    $column = [
        'kind' => 'column',
        'schema' => (string) $row['TABLE_SCHEMA'],
        'table' => (string) $row['TABLE_NAME'],
        'column' => (string) $row['COLUMN_NAME'],
        'ordinal' => (int) $row['ORDINAL_POSITION'],
        'column_type' => (string) $row['COLUMN_TYPE'],
        'nullable' => ($row['IS_NULLABLE'] ?? '') === 'YES',
        'column_key' => (string) ($row['COLUMN_KEY'] ?? ''),
        'extra' => (string) ($row['EXTRA'] ?? ''),
        'comment' => (string) ($row['COLUMN_COMMENT'] ?? ''),
    ];
    if ($row['COLUMN_DEFAULT'] !== null) {
        $column['default'] = (string) $row['COLUMN_DEFAULT'];
    }
    echo json_encode($column, JSON_UNESCAPED_UNICODE), "\n";
    $count++;
}

echo "#END {$count}\n";
