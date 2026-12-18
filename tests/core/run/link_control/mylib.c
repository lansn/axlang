/* A2 链接控制回归用例：外部 C 静态库符号（ax int 映射 int64_t/long long）。
 * 由 tests/run_all_tests.sh 在运行时用 gcc 编译为 libmyadd.a（产物不入库），
 * link_control_test.ax 通过 -L/-l 链接本库并调用 ax_link_control_add。
 */
long long ax_link_control_add(long long a, long long b) {
    return a + b * 2;
}
