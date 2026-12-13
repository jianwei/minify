# Minify 三语言功能契约结果

| 编号 | 名称 | 类别 | PHP | Rust | C++ | 说明 |
| --- | --- | --- | --- | --- | --- | --- |
| OPT-001 | 启用 Builder 后返回 Builder 页面 | PHP 独有回退 | PASS | FALLBACK | FALLBACK |  |
| OPT-002 | 启用静态生成后返回代际重定向 | PHP 独有回退 | PASS | FALLBACK | FALLBACK |  |

## 汇总

| 实现 | 通过 | 回退 PHP | 失败 | 不适用 |
| --- | ---: | ---: | ---: | ---: |
| PHP | 2 | - | 0 | 0 |
| RUST | 0 | 2 | 0 | 0 |
| CPP | 0 | 2 | 0 | 0 |
