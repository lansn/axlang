//! C 头文件绑定模块（X-P1-4）。
//!
//! 提供 `import C.bind("foo.h")` 自动绑定能力：解析 C 头文件中的结构体、
//! 常量、函数原型，并发射为 C 声明插入 ax 生成的 C 源码中。

pub mod cheader;
