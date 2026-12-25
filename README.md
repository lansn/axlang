# axc — axlang Compiler

**Git Remote**: https://github.com/lansn/axlang.git  
**Git Remote (Gitee)**: https://gitee.com/lansn/axlang.git  

**Version**: 0.0.32  

axlang is a statically-typed, compiled, object-oriented systems programming language. The compiler `axc` is implemented in Rust, generates standard C11 code, and relies on the system C compiler for final codegen. All compiler, standard library, and documentation are developed under the same repository.

The sole source of truth for the language is `docs/axlang-language-spec.md` (English) / `docs/axlang-language-spec-zh.md` (Chinese). Gaps and deviations are documented in `docs/AXLANG_PEER_GAP_ANALYSIS.md`.

> **Implementation language: Rust** (`rust/`, single exe approx. 1.1 MB, zero runtime dependencies).
>
> **Taking over this project**: read `docs/axlang-language-spec.md` first.

---

## axlang Core Tenets (铁律)

axlang follows the following four core tenets as the absolute baseline of language design and implementation. No feature, extension, or optimization may violate them:

### 1. No Runtime GC

axlang is a systems programming language and **does not introduce runtime garbage collection (Runtime GC)**:

- **No GC thread**: The runtime contains no background garbage collection thread and no STW (Stop-The-World) pauses.
- **No reference counting**: Object lifecycles are explicitly controlled by the program; no automatic retain/release is inserted.
- **Manual memory management**: Allocation uses `malloc` / arena; release uses `free` / `ax_arena_free` / `defer`, all explicitly performed by the program.
- **Compile-time ownership**: `move` semantics zero out the source variable at compile time (arrays `len=0,data=NULL`, objects `NULL`), preventing double free with zero runtime overhead.
- **Link-time dead code elimination**: Compilation uses `-ffunction-sections -fdata-sections -Wl,--gc-sections`, removing only never-called function sections. This is a compiler/toolchain optimization and **does not affect runtime behavior**.

```ax
// Example: explicit arena management, defer guarantees release
arena = ax_arena_create()
defer ax_arena_free(arena)
```

### 2. Memory Safety

- **Static type system**: Type errors are caught at compile time, eliminating runtime type confusion.
- **move semantics**: Prevents double free and use-after-free.
- **defer guaranteed release**: Ensures resources are released when a scope exits, preventing leaks.
- **Compile-time ownership analysis**: Zero runtime overhead, no runtime checks.

### 3. Extreme Performance

- **Single exe approx. 1.1 MB, zero runtime dependencies**: Start and run immediately, no runtime environment required.
- **Standard C11 code generation**: Compiled by the system C compiler, fully utilizing backend optimizations; no GCC/Clang extensions used (`__int128`, `__builtin_*`, `__attribute__` are all banned).
- **Function sections + link-time GC**: `-ffunction-sections -fdata-sections -Wl,--gc-sections` removes unreferenced code sections.
- **Precompiled standard library `.o` cache**: User compilation links directly against precompiled `.o` files via `axc compile-std` / `axc compile-core`, avoiding recompiling the standard library each time.
- **No GC thread, no reference counting**: Zero runtime pauses and zero extra overhead.

### 4. Simple Syntax, Easy to Learn (语法简单易学 — 见文知意)

- **C-style declarations**: Only `Type name;` is supported (e.g. `int x;`, `void draw();`). `name: Type;` or `var name: Type = ...` are not supported.
- **Minimal keywords**: Approx. 48 keywords, longest-match operators, intuitive syntax structure.
- **One file = one module**: Module path mirrors directory structure; `import a.b` corresponds to `a/b.ax`.
- **Precise diagnostics**: Error messages point to exact line/column, with text/JSON diagnostic formats.
- **Read the code, know the intent (见文知意)**: Code is documentation — reading the code is enough to understand its intent, no need for thick manuals.

---

## Key Features Implemented (v0.0.32)

| Area | Status | Details |
|------|--------|---------|
| Functions | ✅ | `@inline` / `@noinline` / `@cold` / `@section` / `@weak` / `@volatile` / `@threadLocal` attributes; function overloading by param count + type. Operator overloading is NOT supported — use ordinary functions (e.g. `add(a, b)`) instead. |
| Generics | ✅ | Full generics X-P0-3: function-level `fn<T>(...)`, struct field generics `struct Box<T>`, monomorphization chain (template instantiation, mangle, instance registry, `pending_insts` re-query); `struct Foo { int arr[5] }` field arrays fixed |
| Const generics | ✅ | `type Buffer<T, const N> = T[N]`; array length resolved via `eval_const` then `check_expr` |
| Async/await | ✅ | Lightweight coroutines: `async`/`await`, `Future<T>`, C codegen stub |
| Panic/recover | ✅ | `setjmp`/`longjmp` recovery point stack; `recover()` legal inside `defer`; unrecovered falls back to `ax_trap(R_PANIC)` exit(2) |
| SIMD | ✅ | Vector types `vector<T, N>` / `TyS::Vector(Ty, i64)`; `splat`/`extract`/`insert`/`len` intrinsics; `ax_simd_*` helpers; `@simd` attribute |
| Link control | ✅ | `-l` / `-L` / `--link-arg`; Windows links `-lcrypt32 -lbcrypt -lmsvcrt -lmsvcrt-os` |
| C.header binding | ❌ (removed) | 已移除，用户改用手写 `extern "C" { ... }`；`is_extern_c_lib` 守卫保留 |
| Memory tracking | ✅ | `AXC_TRACK_MEM=1` → `-DAX_TRACK_MEM`; `ax_alloc → ax_alloc_tracked`; leak scan via `tests/leak_scan.sh` |
| Cross-compile | ✅ | host mingw64 16.2.0; ARM / RISC-V / AArch64 / LoongArch toolchains (PATH export per session) |
| OpenSSL + zlib | ✅ | `axrt_aes.c` / `axrt_hmac.c` (OpenSSL EVP/HMAC, `#ifdef HAVE_OPENSSL`); `axrt_gzip.c` / `axrt_zlib.c` / `axrt_flate.c` (zlib, `#ifdef HAVE_ZLIB_H`); compile-time probing `probe_openssl_available()` / `probe_zlib_available()` |
| Compile timeout | ✅ | Global compile timeout 300s, exit code 3, as last resort for `resolve_type_g` / macro expansion / parser infinite loops |
| Macro depth limit | ✅ | `MAX_MACRO_DEPTH = 64`, reports `E2018` on overflow |
| Block nesting depth limit | ✅ | `MAX_BLOCK_DEPTH = 1024`, reports `E2025` on overflow; compilation runs on a 64 MiB stack thread (`AXC_STACK_MB` overrides it) |
| Class syntax simplification | ✅ | Members default `public`, only `private` written explicitly; `protected` abolished; constructor declared as class-name `Name(params)`, `constructor` keyword and named constructor `constructor.Name` abolished; inheritance/implementation unified under `:` (`class Dog : Animal`, `class MyRect : ShapeBase, Shape`); `struct` cannot use `:` |

---

## Usage

```bash
dist\axc.exe check samples\01_hello.ax        # lexical / syntax / semantic check
dist\axc.exe build samples\01_hello.ax -o hi  # generate C11 + invoke system C compiler to produce executable
dist\axc.exe run   samples\01_hello.ax        # build then execute immediately
```

Options: `-o <path>`, `--emit=c`, `--dump=ast|types|c`, `--diag=text|json`, `-Werror`, `--cc=<path>`, `--keep`, `--lang=en|zh` (diagnostic language, default English; also via `AXC_LANG` or `axc.toml`), `-V/--version`.

Exit codes: `0` success, `1` error-level diagnostics, `2` target program crashed at runtime (R101–R107), `3` global compile timeout.

### Library precompilation

```bash
dist\axc.exe compile-core    # precompile axrt runtime + stdlib into .o cache (tracked variant with --track-mem)
dist\axc.exe compile-rtc     # precompile only axrt runtime
dist\axc.exe compile-std     # precompile only standard library
```

The `dist/` release package ships all precompiled `.o` + `.hash` caches, so users can use them directly without running precompilation first. `axc` does not auto-run precompilation at startup; if the cache is missing, it falls back to just-in-time compilation.

---

## Build

```bash
cd rust && cargo build --release    # → rust/target/release/axc.exe (approx. 1.1 MB)
cp target/release/axc.exe ../dist/axc.exe
```

`rust\build.cmd` is the equivalent script under cmd (first searches PATH, falls back to `~/.cargo/bin` — Windows environment variables are fixed at process start, so after rustup installation `cargo` is still invisible in **already open** terminals). Toolchain configuration (machine lacks `link.exe`, switched to GNU target + `rust-lld`) is recorded in the script header.

Deployment: after `cargo build --release`, copy `axc.exe` to `dist/` and sync `rt/`/`std/`/`lib/`, then `md5sum` double-check.

---

## Examples

`samples/` contains 12 directly runnable programs plus multi-module projects under `samples/demo/`, covering types, control flow, classes and interfaces, error handling (`result` + `match`, `try`/`catch`/`finally`), containers, amounts, `defer`, crash demonstrations, and complete business examples:

```bash
python samples/run_all.py     # run all at once, printing each program's output
```

See `samples/README.md` for details.

---

## Structure

```
axc/rtc/axrt.{h,c}           Runtime: strings, decimal, arrays, map (insertion order),
                             console UTF-8 (ax_console_utf8, interactive terminal code page switch only)
rust/src/main.rs             Entry + crate-level overview (pipeline, module responsibilities,
                             exit code contract, compile timeout)
rust/src/cli.rs              Subcommands, C compilation, execution, exit codes,
                             runtime directory detection, OpenSSL/zlib/sqlite probing
rust/src/diag.rs             Diagnostic collection + text/JSONL output
                             (sort key path,line,col,code)
rust/src/types.rs            Type representation, canonical, assignable — single entry point
rust/src/frontend/           Frontend: lexer.rs lexer, parser.rs syntax,
                             ast.rs AST nodes + --dump=ast serialization
rust/src/sema/               Semantics: mod.rs main class and semantic slots,
                             stmt.rs statement-level, expr.rs expression-level,
                             member.rs member access/method calls/constant evaluation
rust/src/backend/            C11 backend: mod.rs program-level (class flattening, vtable,
                             main wrapper), codegen_fn.rs statement-level (defer/try/catch
                             expansion, while condition frame drop), codegen_expr.rs
                             expression-level + match
dist/axc.exe                 Distribution artifact (release build copy)
legacy/                      Archived Python reference implementation (zip, not part of build)
samples/                     Directly runnable examples + run_all.py
tests/                       Test cases: lex/parse/sema/own/run/mod (mod is multi-file
                             module test cases: tests/mod/<ID>/main.ax)
tests/runtests.py            Test driver
```

The `//!` comments at the head of each source file describe responsibilities, inputs/outputs, and key invariants — they are the first entry point for deep understanding.

The runtime `axc/rtc/` is implementation-language agnostic: generated code `#include "axrt.h"`, and `build` copies it into a temp directory to compile together.

---

## Memory Management / No Runtime GC

axlang is a systems programming language, **does not introduce runtime garbage collection (Runtime GC)**:

- **No GC thread**: The runtime contains no background garbage collection thread and no STW (Stop-The-World) pauses.
- **No reference counting**: Object lifecycles are explicitly controlled by the program; no automatic retain/release is inserted.
- **Manual memory management**: Allocation uses `malloc` / arena; release uses `free` / `ax_arena_free` / `defer`, all explicitly performed by the program.
- **Compile-time ownership**: `move` semantics zero out the source variable at compile time (arrays `len=0,data=NULL`, objects `NULL`), preventing double free with zero runtime overhead.
- **Link-time dead code elimination**: Compilation uses `-ffunction-sections -fdata-sections -Wl,--gc-sections`, removing only never-called function sections. This is a compiler/toolchain optimization and **does not affect runtime behavior**.

```ax
// Example: explicit arena management, defer guarantees release
arena = ax_arena_create()
defer ax_arena_free(arena)
```

Memory leak tracking: build with `AXC_TRACK_MEM=1` to enable `-DAX_TRACK_MEM`; `ax_alloc` routes to `ax_alloc_tracked`; run `tests/leak_scan.sh` to scan for leaked allocations.

---

## FFI / unsafe

axlang supports `extern "C" { ... }` to declare external C functions, and `unsafe { ... }` blocks to call them. The design follows the "obvious from code" principle: `extern` functions are signature-only declarations with no function body; `unsafe` blocks expand block contents directly in the C backend (C itself is unsafe), with zero runtime overhead.

```ax
extern "C" {
    int puts(string s);
}

int main() {
    unsafe {
        puts("hello from axlang FFI")
    }
    return 0
}
```

- `extern "C" { int foo(string s); }`: declare an external C function, `ret` and `params` resolved per axlang type system; function body is not allowed (reports `E3046`).
- `unsafe { ... }`: wraps calls to extern functions, generating direct C-level calls with no wrapper or runtime check.
- Tests: `tests/run/FFI-1.ax` + `FFI-1.out`.

---

## Testing

```bash
python tests/runtests.py            # full suite (auto-detects compiler)
python tests/runtests.py run -v     # end-to-end only, prints each case
python tests/runtests.py --axc=xxx  # specify compiler (default rust/target/release → dist)
```

- Negative cases (`lex|parse|sema|own`): first line `// EXPECT: E4001`, asserts **exactly one** diagnostic with matching code; `// EXPECT: PASS` means no errors expected.
- Positive cases (`run`): place `<ID>.fixture` (`AX_DB_FIXTURE`), `<ID>.out` (expected stdout, byte-exact), `<ID>.exit`, `<ID>.errsub`, `<ID>.args` in the same directory.
- Leak scan: `tests/leak_scan.sh dist/axc.exe tests/run` (runs each `.ax` under `AXC_TRACK_MEM=1`).

Current: test suite passes with no new regressions introduced by the v0.0.31 codegen changes (while condition frame off-by-one + condition temporary immediate drop). Pre-existing leaky/crash cases (e.g. `Robust-RT-*`, `channel_test`, `db_sqlite_test`, `file_handle_test`, `crypto_test`, `c_field_test`) are tracked separately and unrelated to this release.

---

## Standard Library (Stdlib)

axlang standard library sources are written in ax syntax, located at `axc/std/` (shipped to `dist/axc/std/` with the compiler release). The `axc` compiler parses their semantics and generates C11 code. Standard library `.c` files are precompiled into `.o` object files, cached under `dist/obj/win/lib/` (and `dist/axc/lib/gen/` for generated C), so user compilation links directly against precompiled `.o` files without recompiling the standard library each time.

Detailed status: see `docs/STDLIB-ACTUAL.md`.

### Release package layout (`dist/`)

- `axc.exe` — compiler executable (at `dist/` root)
- `gcc/bin/` — platform-bundled gcc (Windows: `gcc.exe`); axc searches here first, then falls back to `$PATH`
- `axc/rtc/` — C runtime sources (`axrt.h`, `axrt_core.c`, `axrt_str.c`, `axrt_file.c`, `axrt_json.c`, `axrt_os.c`, `axrt_sync.c`, `axrt_atomic.c`, `axrt_time.c`, `axrt_strconv.c`, `axrt_csv.c`, `axrt_decimal.c`, `axrt_filepath.c`, `axrt_rand.c`, `axrt_sort.c`, `axrt_aes.c`, `axrt_hmac.c`, `axrt_gzip.c`, `axrt_zlib.c`, `axrt_flate.c`, `axrt_tls.c`, `axrt_sqlite.c`, …)
- `axc/stdlib/` — standard library C declaration header `axc_stdlib.h`
- `axc/obj/win/lib/` / `dist/axc/lib/gen/` — precompiled `.o` + `.hash` cache (reused by user compilation)
- `axc/std/` — standard library ax sources (`io.ax`, `json.ax`, `os.ax`, `strconv.ax`, `math.ax`, `errors.ax`, `string.ax`, `file.ax`, `sync.ax`, `atomic.ax`, `net/url.ax`, `crypto/tls.ax`, `db/sqlite.ax`, …)

### Implemented modules (v0.0.31, P0→P3)

io, math, json, file, os, strconv, string, sync, atomic, errors, decimal, Int/Float/Bool/Enum, Array, Map, Range, thread/queue, filepath, rand, sort, slices, bytes, unique, bufio, csv, log, net.url, crypto.tls, db.sqlite.

Standard library functions use camelCase, e.g.:

- `io.readLine`, `io.readFile`, `io.write`, `io.writeLine`
- `math.abs`, `math.max`, `math.sqrt`, `math.pow`, `math.sin`, `math.cos`, `math.tan`, `math.exp`, `math.log`, `math.isNaN`, `math.isInf`
- `json.parse`, `json.stringify`, `json.marshalIndent`, `json.valid`
- `os.getenv`, `os.exit`, `os.getwd`, `os.chdir`, `os.getpid`, `os.getppid`, `os.hostname`, `os.setenv`, `os.unsetenv`
- `strconv.atoi`, `strconv.itoa`, `strconv.parseBool`, `strconv.formatBool`, `strconv.parseFloat`, `strconv.formatFloat`, `strconv.parseInt`, `strconv.formatInt`, `strconv.parseUint`, `strconv.formatUint`, `strconv.canBackquote`, `strconv.quote`, `strconv.unquote`
- `string.compare`, `string.contains`, `string.indexOf`, `string.trim`, `string.toUpper`, `string.toLower`, `string.repeat`, `string.replace`, `string.startswith`, `string.endswith`, `string.isDigit`, `string.isAlpha`, `string.isSpace`, `string.isLower`, `string.isUpper`, `string.isAlnum`
- `file.open`, `file.create`, `file.append`, `file.remove`, `file.rename`, `file.exists`, `file.mkdir`, `file.isDir`, `file.isFile`, `file.size`, `file.modTime`, `file.writeAll`, `file.chmod`, `file.chtimes`, `file.tempFile`
- `sync.mutexLock`, `sync.mutexUnlock`, `sync.rwmutexLock`, `sync.rwmutexUnlock`, `sync.rwmutexRLock`, `sync.rwmutexRunlock`, `sync.waitgroupAdd`, `sync.waitgroupDone`, `sync.waitgroupWait`, `sync.onceDo`
- `atomic.addInt`, `atomic.loadInt`, `atomic.storeInt`, `atomic.compareAndSwapInt`
- `errors.newError`, `errors.errorIs`, `errors.errorAs`
- `net.url.encode`, `net.url.decode` (via `std.net.url`)
- `crypto.tls.ctxNew`, `crypto.tls.ctxSetCaFile`, `crypto.tls.ctxFree`, `crypto.tls.connect`, `crypto.tls.send`, `crypto.tls.recv`, `crypto.tls.close` (via `std.crypto.tls`, `#ifdef HAVE_OPENSSL`)
- `db.sqlite.open`, `db.sqlite.exec`, `db.sqlite.prepare`, `db.sqlite.bindText`, `db.sqlite.bindInt`, `db.sqlite.step`, `db.sqlite.columnText`, `db.sqlite.columnInt`, `db.sqlite.columnCount`, `db.sqlite.finalize`, `db.sqlite.close` (via `std.db.sqlite`, `#ifdef HAVE_SQLITE3`)

All ax sources declare underlying `ax_*` C primitives via `extern "C"` and call them inside `unsafe {}` blocks, depending on `axc/rtc/axrt.h` / `axrt_*.c` C runtime primitives.

### OpenSSL / zlib / SQLite availability

`HAVE_OPENSSL` / `HAVE_ZLIB_H` / `HAVE_SQLITE3` are passed via `-D` only when the corresponding system development libraries are detected at compile time (`probe_openssl_available()` / `probe_zlib_available()` / `probe_sqlite3_available()`). When not installed, the affected modules degrade to stubs with no link errors.

---

## Notes

- A C compiler is required (specifiable via `--cc` or `$AX_CC`). `dist\axc.exe` is a standalone Rust-compiled program and does not depend on Python.
- Running `tests/runtests.py` / `samples/run_all.py` requires Python 3 (driver scripts only, not the compiler implementation).
- `decimal` uses standard C11 struct `ax_dec` (`ax_i128 { int64_t hi; uint64_t lo }` coefficient + `int32_t scale`, 24 bytes actual / 32 bytes aligned; `CONFLICT-5` closed), semantics are 128-bit decimal fixed-point, no GCC/Clang extensions.
- Unimplemented list (complete borrow lifetime, arena, anonymous function backend, time module) see `docs/AXLANG_PEER_GAP_ANALYSIS.md`.
- Git: `git push github main` + `git push origin main:master`; `.workbuddy/` is not in the repo; concurrent sessions share the working tree — strictly **no `git add -A`**, add files by name one by one.

---

## Windows Chinese Display

Generated executables output Chinese in the Windows console without manually running `chcp`: the `main` entry calls `ax_console_utf8()`, switching the console code page from the system default (936/GBK on Chinese systems) to UTF-8, and restores the original value on exit (including runtime crash `exit(2)`).

- Switching happens only when **truly attached to a console** (`_isatty` check). When redirected to a file or pipe, bytes are written as-is, code page unchanged, so `axc run x.ax > out.txt` yields pure UTF-8 text, and byte-exact comparisons in tests are unaffected.
- If a terminal still shows boxes/question marks, it's because the **console font** lacks Chinese glyphs (select Consolas or NSimSun), not an encoding issue.
- **Source files must be UTF-8**. `.ax` files saved as "ANSI" or GBK by Notepad will directly report `axc: 源文件不是合法 UTF-8` (intentional: never guess encoding, avoid silently producing garbled strings).

---

## Cross-Compilation Toolchains (export PATH per session)

- host: mingw64 16.2.0
- ARM: `portable/arm-toolchain/bin`
- RISC-V: `portable/riscv-toolchain/bin`
- AArch64: `portable/aarch64-toolchain/bin`
- LoongArch: `portable/loongarch-toolchain`