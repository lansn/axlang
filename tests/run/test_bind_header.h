// X-P1-4 C.header 自动绑定测试头文件
#ifndef TEST_BIND_HEADER_H
#define TEST_BIND_HEADER_H

#define BIND_MAX 100
#define BIND_PI 3

typedef struct {
    int x;
    int y;
} BindPoint;

int bind_add(int a, int b) { return a + b; }
int bind_max(int a, int b) { return a > b ? a : b; }

#endif
