/* axrt_atomic.c -- axlang 运行时模块 */
#include "axrt.h"
#include "axrt_internal.h"


void ax_atomic_store_int(volatile int64_t* addr, int64_t val) {
    if (!addr) return;
    _Atomic int64_t* p = (_Atomic int64_t*)addr;
    atomic_store(p, val);
}


int ax_atomic_compare_and_swap_int(volatile int64_t* addr, int64_t old, int64_t new) {
    if (!addr) return 0;
    _Atomic int64_t* p = (_Atomic int64_t*)addr;
    int64_t expected = old;
    return atomic_compare_exchange_strong(p, &expected, new) ? 1 : 0;
}


int64_t ax_atomic_add_int(volatile int64_t* addr, int64_t delta) {
    if (!addr) return 0;
    _Atomic int64_t* p = (_Atomic int64_t*)addr;
    return atomic_fetch_add(p, delta) + delta;
}


int64_t ax_atomic_load_int(volatile int64_t* addr) {
    if (!addr) return 0;
    _Atomic int64_t* p = (_Atomic int64_t*)addr;
    return atomic_load(p);
}


/* ================================================================ 内存序扩展（A6）
 * order 取 C11 memory_order 枚举值：
 *   0=relaxed 1=consume 2=acquire 3=release 4=acq_rel 5=seq_cst
 * 非法值一律归一化为 seq_cst（防御式，避免未定义行为）。
 * 全部使用 stdatomic.h explicit 系列——纯 C11 标准，无 GNU 内建。 */

/* 把任意 int 归一化为合法 memory_order；consume 与非法值回落 seq_cst。 */
static memory_order ax_atomic_normalize_order(int order) {
    switch (order) {
    case memory_order_relaxed:  return memory_order_relaxed;
    case memory_order_acquire:  return memory_order_acquire;
    case memory_order_release:  return memory_order_release;
    case memory_order_acq_rel:  return memory_order_acq_rel;
    default:                    return memory_order_seq_cst;
    }
}

/* C11 规定 CAS 的失败序不能强于成功序，且不得为 release/acq_rel。 */
static memory_order ax_atomic_cas_fail_order(memory_order succ) {
    if (succ == memory_order_release || succ == memory_order_acq_rel) {
        return memory_order_acquire;
    }
    return succ;
}

int64_t ax_atomic_add_ord_int(volatile int64_t* addr, int64_t delta, int order) {
    if (!addr) return 0;
    _Atomic int64_t* p = (_Atomic int64_t*)addr;
    memory_order mo = ax_atomic_normalize_order(order);
    return atomic_fetch_add_explicit(p, delta, mo) + delta;
}

int64_t ax_atomic_load_ord_int(volatile int64_t* addr, int order) {
    if (!addr) return 0;
    _Atomic int64_t* p = (_Atomic int64_t*)addr;
    return atomic_load_explicit(p, ax_atomic_normalize_order(order));
}

void ax_atomic_store_ord_int(volatile int64_t* addr, int64_t val, int order) {
    if (!addr) return;
    _Atomic int64_t* p = (_Atomic int64_t*)addr;
    /* C11 规定 store 不得用 acquire/consume/acq_rel，release 以下才合法。 */
    memory_order mo = ax_atomic_normalize_order(order);
    if (mo == memory_order_acquire || mo == memory_order_acq_rel) {
        mo = memory_order_seq_cst;
    }
    atomic_store_explicit(p, val, mo);
}

int ax_atomic_compare_and_swap_ord_int(volatile int64_t* addr, int64_t old, int64_t new, int order) {
    if (!addr) return 0;
    _Atomic int64_t* p = (_Atomic int64_t*)addr;
    memory_order succ = ax_atomic_normalize_order(order);
    memory_order fail = ax_atomic_cas_fail_order(succ);
    int64_t expected = old;
    return atomic_compare_exchange_strong_explicit(p, &expected, new, succ, fail) ? 1 : 0;
}


/* ================================================================ ax_std_atomic_* 包装层 */
/* 供 ax 编译器 codegen 的 module_call 调用，参数用 void* 兼容 ax_stdlib.h 声明。 */

int64_t ax_std_atomic_add_int(void* addr, int64_t delta) {
    return ax_atomic_add_int((volatile int64_t*)addr, delta);
}


int64_t ax_std_atomic_load_int(void* addr) {
    return ax_atomic_load_int((volatile int64_t*)addr);
}


void ax_std_atomic_store_int(void* addr, int64_t val) {
    ax_atomic_store_int((volatile int64_t*)addr, val);
}


int ax_std_atomic_compare_and_swap_int(void* addr, int64_t old, int64_t new) {
    return ax_atomic_compare_and_swap_int((volatile int64_t*)addr, old, new);
}


int64_t ax_std_atomic_add_ord_int(void* addr, int64_t delta, int order) {
    return ax_atomic_add_ord_int((volatile int64_t*)addr, delta, order);
}


int64_t ax_std_atomic_load_ord_int(void* addr, int order) {
    return ax_atomic_load_ord_int((volatile int64_t*)addr, order);
}


void ax_std_atomic_store_ord_int(void* addr, int64_t val, int order) {
    ax_atomic_store_ord_int((volatile int64_t*)addr, val, order);
}


int ax_std_atomic_compare_and_swap_ord_int(void* addr, int64_t old, int64_t new, int order) {
    return ax_atomic_compare_and_swap_ord_int((volatile int64_t*)addr, old, new, order);
}
