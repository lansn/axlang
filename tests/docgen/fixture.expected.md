# 模块 fixture

## 函数

### main

```ax
public int main()
```

主函数：入口

## 类型

### const int DEFAULT_POOL

全局配置常量：默认池大小

### struct Point

几何点：二维坐标


### enum Color

颜色枚举：基础调色板

- `Red`
- `Green`
- `Blue`

### type Buffer<T, const N> = T[N]

字节缓冲区：定长泛型容器

### class MathUtil

数学助手：提供加法与倍增

- 字段 `int base`
- 方法 `add(int a, int b) int`：两数相加
- 方法 `static twice(int v) int`：静态倍增

