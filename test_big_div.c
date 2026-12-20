#include <stdio.h>
#include "axrt.h"

extern ax_str big__div(ax_str, ax_str);
extern ax_str big__mod(ax_str, ax_str);

int main() {
    ax_str r1 = big__div(AX_S("5"), AX_S("5"));
    ax_str r2 = big__div(AX_S("10"), AX_S("5"));
    ax_str r3 = big__div(AX_S("17"), AX_S("5"));
    ax_str r4 = big__mod(AX_S("17"), AX_S("5"));
    ax_str r5 = big__mod(AX_S("20"), AX_S("4"));

    printf("div 5/5 = %.*s\n", (int)ax_str_len(r1), ax_str_data(r1));
    printf("div 10/5 = %.*s\n", (int)ax_str_len(r2), ax_str_data(r2));
    printf("div 17/5 = %.*s\n", (int)ax_str_len(r3), ax_str_data(r3));
    printf("mod 17%%5 = %.*s\n", (int)ax_str_len(r4), ax_str_data(r4));
    printf("mod 20%%4 = %.*s\n", (int)ax_str_len(r5), ax_str_data(r5));

    printf("len(r2)=%d, data[0]=%c, data[1]=%c\n", (int)ax_str_len(r2),
           ax_str_len(r2) > 0 ? (char)ax_str_data(r2)[0] : '?',
           ax_str_len(r2) > 1 ? (char)ax_str_data(r2)[1] : '?');

    return 0;
}
