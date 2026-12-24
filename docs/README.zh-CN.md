# urldecoder

[English](../README.md) | 简体中文

cli 工具，寻找并解码文件中的 URL，也可以作为 rust lib 使用。专注于性能优化。

解码可以缩短字符串长度，增加源码可读性，非常适合用于博客、文章和文档中。例如：

```diff
- https://github.com/lxl66566/my-college-files/tree/main/%E4%BF%A1%E6%81%AF%E7%A7%91%E5%AD%A6%E4%B8%8E%E5%B7%A5%E7%A8%8B%E5%AD%A6%E9%99%A2/%E5%B5%8C%E5%85%A5%E5%BC%8F%E7%B3%BB%E7%BB%9F
+ https://github.com/lxl66566/my-college-files/tree/main/信息科学与工程学院/嵌入式系统
```

## 使用方法

### 命令行

可以在 [Release](https://github.com/lxl66566/urldecoder/releases) 下载对应版本的可执行文件。

```sh
Usage: urldecoder [OPTIONS] <FILES>...

Arguments:
  <FILES>...  传入的文件，支持 wildcard 匹配

Options:
  -d, --dry-run            仅测试运行结果，不修改文件
  -n, --no-output          不在命令行输出解码结果
  -e, --exclude <EXCLUDE>  排除文件或文件夹，相对路径的前缀匹配，不支持 wildcard
      --escape-space       不将 `%20` 解码为空格，markdown 友好
  -h, --help               打印帮助
  -V, --version            打印版本

Examples:
urldecoder test/t.md        # 解码 test/t.md
urldecoder *.md -e my.md    # 解码当前文件夹下所有 `.md` 结尾的文件，除了 `my.md`
urldecoder **/*             # 解码当前文件夹及其子文件夹的所有文件
```

默认情况下将排除 `node_modules` 文件夹。

我的用例：

```sh
urldecoder -e src/.vuepress/.cache -e src/.vuepress/.temp -e src/.vuepress/dist --escape-space 'src/**/*.md' 'src/.vuepress/components/*' 'src/.vuepress/data/*'
```

### rust 库

前往 [docs.rs](https://docs.rs/urldecoder) 查看文档。

```rust
use std::borrow::Cow;
use urldecoder::{DecodeOptions, SpaceMode, decode_str, decode_percent};

// 无变化时直接借用输入，不分配。
let decoded: Cow<str> = decode_str("https://a.com/%E5%A4%A9%E6%B0%94", &DecodeOptions::new()).unwrap();
assert_eq!(decoded, "https://a.com/天气");

// 保留 `%20`；也可以不扫描 URL，直接解码裸的 percent-encoded 内容。
let options = DecodeOptions::new().with_space(SpaceMode::KeepEncoded);
assert_eq!(decode_percent(b"a%20b%21", &options).unwrap().as_ref(), b"a%20b!");
```

入口：

- `decode_str` / `decode_bytes`: 解码 buffer 中的 URL，返回 `Cow`，无变化时借用输入。
- `decode_percent`: 不扫描 URL，解码整个输入中的 percent 转义。
- `decode_to_writer`: 将解码结果流式写入任意 `Write`。
- `decode_in_place`: 在 `&mut [u8]` 上零分配解码。
- `decode_file` / `decode_files`: 解码单个文件或并行解码多个文件，可选 `WriteStrategy::Atomic`（临时文件 + 原子 rename）或 `WriteStrategy::InPlace`，以及 `dry_run`。
- `StreamDecoder` / `decode_reader`: 跨 chunk 边界解码 `Read` 流。
- `Observer`: 接收每个发生变化的 URL；`NoOpObserver` 会让 observer 相关代码在编译期被消除。

选项：

- `DecodeOptions`: `SpaceMode`、`plus_as_space`、`strict`（拒绝非法转义）以及 `UrlRule`（自定义 URL 前缀与字符集）。
- `FileOptions`: `decode`、`dry_run`、`strategy`。

features:

- `bin`: 用于编译 cli 程序，启用 clap + glob 依赖。

## benchmark

测试环境：Ryzen 7950x, NixOS

字符串/文本内容：90% 的 ASCII 普通文本 + 10% 的 URL 字符串

<!-- prettier-ignore -->
|用例|吞吐量|
|---|---|
|单线程 `decode_to_writer`（std::io::sink）|9.378 GiB/s|
|单线程 `decode_in_place`（包含 harness 的输入克隆）|1.759 GiB/s|
|32KB 单文件解码（dry run, read only）|3.901 GiB/s|
|32KB 单文件解码（atomic write）|743.1 MiB/s|
|32KB 单文件解码（in place）|1.035 GiB/s|
|10MB 单文件解码（dry run, read only）|6.416 GiB/s|
|10MB 单文件解码（atomic write）|1.206 GiB/s|
|10MB 单文件解码（in place）|2.059 GiB/s|
|32 × 32KB 文件并行解码（dry run, read only，`decode_files`）|26.61 GiB/s|
|32 × 32KB 文件并行解码（`decode_files`）|1.04 GiB/s|

```sh
cargo bench --bench single_thread
cargo bench --bench single_file
cargo bench --bench multi_files
```

## fuzz

```sh
cargo fuzz run fuzz_target_unsafe -- -max_len=131072 -jobs=32
```
