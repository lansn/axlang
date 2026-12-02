/* axrt_cmp.c -- axlang 运行时模块：math.cmp 有序值比较（对标 Go cmp）
 * 纯标准 C11，无 GNU/Clang 扩展。
 */
#include "axrt.h"
#include "axrt_internal.h"

/* 类型排序序号：用于不同类型之间的比较。
 * 越小越小：bool < int < float < decimal < string < 其它 */
static int type_order(uint32_t tag) {
    switch (tag) {
        case AX_TAG_BOOL:   return 0;
        case AX_TAG_INT:
        case AX_TAG_INT8:
        case AX_TAG_INT16:
        case AX_TAG_INT32:
        case AX_TAG_UINT:
        case AX_TAG_UINT8:
        case AX_TAG_UINT16:
        case AX_TAG_UINT32: return 1;
        case AX_TAG_FLOAT:  return 2;
        case AX_TAG_DEC:    return 3;
        case AX_TAG_STRING: return 4;
        default:            return 5; /* array, map, object, 其它 */
    }
}

/* 比较两个 int64 值，返回 -1/0/1 */
static int cmp_i64(int64_t a, int64_t b) {
    if (a < b) return -1;
    if (a > b) return 1;
    return 0;
}

/* 比较两个 double 值，返回 -1/0/1（NaN 视为大于任何有限值） */
static int cmp_f64(double a, double b) {
    int a_nan = ax_math_isnan(a);
    int b_nan = ax_math_isnan(b);
    if (a_nan && b_nan) return 0;
    if (a_nan) return 1;
    if (b_nan) return -1;
    if (a < b) return -1;
    if (a > b) return 1;
    return 0;
}

/* ax_std_math_cmp_compare：比较两个有序值，返回 -1/0/1 */
int ax_std_math_cmp_compare(ax_box* a, ax_box* b) {
    uint32_t ta = a->tag;
    uint32_t tb = b->tag;

    /* 类型不同：按类型序号排序 */
    int oa = type_order(ta);
    int ob = type_order(tb);
    if (oa != ob) {
        return cmp_i64(oa, ob);
    }

    /* 同类型：按值比较 */
    switch (ta) {
        case AX_TAG_BOOL: {
            int va = ax_unbox_bool(a, __FILE__, __LINE__, 0);
            int vb = ax_unbox_bool(b, __FILE__, __LINE__, 0);
            return cmp_i64(va, vb);
        }
        case AX_TAG_INT:
        case AX_TAG_INT8:
        case AX_TAG_INT16:
        case AX_TAG_INT32: {
            int64_t va = ax_unbox_int(a, __FILE__, __LINE__, 0);
            int64_t vb = ax_unbox_int(b, __FILE__, __LINE__, 0);
            return cmp_i64(va, vb);
        }
        case AX_TAG_UINT:
        case AX_TAG_UINT8:
        case AX_TAG_UINT16:
        case AX_TAG_UINT32: {
            /* 无符号整数按 int64 比较（axlang int 为有符号 64 位） */
            int64_t va = ax_unbox_int(a, __FILE__, __LINE__, 0);
            int64_t vb = ax_unbox_int(b, __FILE__, __LINE__, 0);
            return cmp_i64(va, vb);
        }
        case AX_TAG_FLOAT: {
            double va = ax_unbox_f64(a, __FILE__, __LINE__, 0);
            double vb = ax_unbox_f64(b, __FILE__, __LINE__, 0);
            return cmp_f64(va, vb);
        }
        case AX_TAG_DEC: {
            ax_dec va = ax_unbox_dec(a, __FILE__, __LINE__, 0);
            ax_dec vb = ax_unbox_dec(b, __FILE__, __LINE__, 0);
            return ax_dec_cmp(va, vb);
        }
        case AX_TAG_STRING: {
            ax_str va = ax_unbox_str(a, __FILE__, __LINE__, 0);
            ax_str vb = ax_unbox_str(b, __FILE__, __LINE__, 0);
            int c = ax_str_cmp(va, vb);
            if (c < 0) return -1;
            if (c > 0) return 1;
            return 0;
        }
        default: {
            /* 数组、映射等复杂类型：按指针地址比较，相同指针视为相等 */
            if (a == b) return 0;
            return cmp_i64((int64_t)(uintptr_t)a, (int64_t)(uintptr_t)b);
        }
    }
}

/* ax_std_math_cmp_less：判断 a < b，返回 1/0 */
int ax_std_math_cmp_less(ax_box* a, ax_box* b) {
    return ax_std_math_cmp_compare(a, b) < 0 ? 1 : 0;
}
