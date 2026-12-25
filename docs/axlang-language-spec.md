# axlang Language Specification

**Git Remote**: https://github.com/lansn/axlang.git  
**Git Remote (Gitee)**: https://gitee.com/lansn/axlang.git  

**Version**: 0.0.32  
**Compiler**: axc (Rust implementation, generates C11 code, then compiled by system C compiler)  
**Source of Truth**: `rust/src/` compiler source code (relative to the axc installation directory)  
**Applicability**: The compiler source code takes precedence; kept in sync with previous design drafts and implementation specifications.

---

## 1. Language Overview

axlang is a statically-typed, compiled, object-oriented systems programming language. The compiler is a single executable (approx. 1.1 MB), producing C11 source code which is then compiled by the system C compiler (gcc) into the final executable.

### 1.1 Compilation Pipeline

```
.ax source (UTF-8)
   │ frontend::lexer   Character stream → Token stream (code-point line numbers, interpolation fragmentation)
   ▼
Token stream
   │ frontend::parser  Token stream → AST (error recovery, ambiguity resolution)
   ▼
AST Module ───────────► sema: check results all written into Sema::slots (key = node id)
   │
   ▼
AST + slots
   │ backend (mod / codegen_fn / codegen_expr)
   ▼
Single C translation unit (pure ASCII) + axrt.h
   │ cli: invokes system cc (gcc, overridable via --cc)
   ▼
Executable / shared library / static library
```

### 1.2 Exit Code Contract (external commitment, do not change)

| Code | Meaning |
|------|---------|
| 0    | Success |
| 1    | Error-level diagnostics present |
| 2    | Target program crashed at runtime |

### 1.3 CLI Subcommands and Options

```
axc [check|build|run|env] <file1.ax> [file2.ax] ... [options]
```

If no subcommand is given, it is equivalent to `axc run <file1.ax> [file2.ax] ...` (build then execute immediately). Multiple `.ax` files are independently compiled into `{filename}.o` (with content hash cache), then all linked together to produce the final artifact.

| Subcommand | Meaning |
|------------|---------|
| `check` | Perform lexical → syntax → semantic checking only, report diagnostics, do not generate C (must be explicitly specified) |
| `build` | Generate C11 source and invoke cc to produce an executable |
| `run` | Build then execute immediately, artifact placed in a temp directory and deleted after running (default behavior when subcommand omitted) |
| `compile-core` | Precompile axrt runtime and standard library into .o cache; subsequent `axc run`/`axc build` directly reuse, no need to recompile library code. The `dist/` release package ships all precompiled `.o` + `.hash` caches, so users can use them directly without running `axc compile-core` first. axc does not auto-run precompilation at startup; if the cache is missing, it falls back to just-in-time compilation |
| `compile-rtc` | Precompile only the axrt runtime into .o cache (no standard library) |
| `compile-std` | Precompile only the standard library into .o cache (no runtime) |
| `env` | Display or set compiler environment (similar to `go env`), no file argument needed |
| `targets` | List known cross-compilation targets and the availability status of each target toolchain |
| `doc` | Generate Markdown API documentation from `/** */` doc comments (one of the C3 toolchain trio). `axc doc <file1.ax> [file2.ax ...] [-o out.md]` — without `-o` outputs to stdout; multiple files + `-o` merge into one output. Performs only lexical/syntax analysis + source comment scanning (zero-intrusive, does not modify lexer/parser/AST), associates by line number proximity (allows attribute lines `@xxx` and blank lines in between); collects only `public` items (functions/structs/classes/interfaces/enums/type aliases/consts, and public fields and methods within classes), signatures reconstructed from AST. See `tests/docgen/fixture.ax` |
| `fmt` | Line-level normalization formatter (one of the C3 toolchain trio). `axc fmt <file1.ax> [file2.ax ...] [-o out]` — without `-o` outputs to stdout. Rules: 4-space indentation, space before `{`, spaces around binary operators (`,` / `;` followed by single space), comments after `}` joined on the same line, single-line `{ ... }` kept as-is, blank lines between top-level items collapsed to at most one blank line, block comments stripped of common leading whitespace then re-indented (doc comment `*` alignment preserved), `extern` blocks and bracket depth > 0 keep original newlines. Lexical-level implementation (token + comment span reconstruction), no semantic analysis; idempotent (`fmt(fmt(x)) == fmt(x)`). See `tests/fmt/fixture.ax` |
| `get` | Package dependency fetching (GAP C1). Clones dependencies from git repos into `vendor/<name>@<version>/` according to the `deps` section of `package.json` in the current directory, and records `<name> <version> <commit-sha>` into `package.lock` for version locking. Values are of the form `"<repo-url>@<tag\|branch\|sha>"`. When `lock` matches `[deps]` version and the directory exists, it is reused offline (`[locked]`); on version change, fetch + checkout (`[updated]`). `import <package>.<module>` automatically resolves from the vendor directory when regular search roots miss; declared-but-not-fetched dependencies report E3064. `vendor/` is added to .gitignore (rebuildable artifact), while `package.lock` must be committed (reproducible builds) |
| `doctor` | Self-check for the current target (host or `--target`-specified) toolchain and runtime: C compiler, ar, release directory, .o cache each reported ✓/✗ with fix guidance; exit code 0 = all pass, 1 = missing items |

General options:

| Option | Alias | Meaning |
|--------|-------|---------|
| `-I <dir>` | `--include` | Add module search root (repeatable; entry file directory takes priority) |
| `-o <path>` | `--output` | Output filename |
| `--emit=c` | `-c` | Output only generated C source to stdout |
| `--dump=ast\|hir\|types\|c` | | Dump intermediate artifacts |
| `--diag=text\|json` | | Diagnostic format; json is JSONL |
| `-Werror` | | Promote warnings to errors |
| `--cc=<path>` | | Specify C compiler (defaults to `$AX_CC`/`$CC`, or auto-detected in axc's directory and system PATH; once set, persistently cached to `tmp/.axc_cc_cache` next to axc) |
| `--set=KEY=VALUE` | | `axc env` subcommand only: persistently set compiler paths (e.g. `--set AX_CC=<path-to-gcc>`) |
| `--target=<spec>` | | Cross-compilation target (`arm` / `riscv` / `riscv32` / `aarch64` / `aarch64-linux` / `arm-linux` / `loongarch64` / `loongarch64-linux` or a full triple; see "Cross Compilation and Toolchain" below) |
| `--freestanding` | | Bare-metal mode (no OS; auto-enabled for bare-metal targets) |
| `--gcc-prefix=<prefix>` | | Cross toolchain prefix override (e.g. `arm-none-eabi-`; defaults to derivation from target triple) |
| `--lang=en\|zh` | | Diagnostic message language (default `en`; also settable via `AXC_LANG` env var or `axc.toml`) |
| `-k` | `--keep` | Keep build directory (for inspecting generated code) |
| `--kind=exe\|shared\|static` | | Artifact type: exe (default executable), shared (dynamically linked library .dll/.so/.dylib), or static (statically linked library .lib/.a) |
| `-v` / `-V` / `--version` | | Print version and exit |
| `-h` / `--help` | | Print help |

Language resolution order: `--lang` > env var `AXC_LANG` > `axc.toml` (top-level `lang = "zh"`) > default English.

#### Global Compile Timeout

To prevent axc from hanging indefinitely due to `resolve_type_g` type cycles, recursive macro expansion, or parser infinite loops, the axc main flow runs in a background thread with a **global compile timeout of 300 seconds**:

- On timeout, axc prints a diagnostic and forcibly terminates with exit code `3`;
- The exit code contract (0 success / 1 error / 2 target runtime crash / 3 axc internal timeout) is unaffected; normal compilation does not trigger it;
- Combined with `resolve_type_g` type-definition cycle protection (`E3003`), macro expansion depth limit (`E2018`), and block nesting depth limit (`E2025`, `MAX_BLOCK_DEPTH=1024`), common infinite-loop and stack-overflow sources are intercepted at the syntax/semantic layer, with timeout as the final backstop;
- The compilation thread is given an explicit 64 MiB stack (`AXC_STACK_MB` overrides it) to carry recursive-descent parsing of deeply nested blocks.

### Cross Compilation and Toolchain

**axc releases do not bundle any C toolchain**. axc is a two-stage compiler ("ax → C11 → invoke system C compiler"); the C toolchain is a runtime dependency, not part of axc itself — this keeps axc.exe at only about 2 MB.

**Host build** (default, without `--target`) requires only an available gcc or clang. axc discovers it in the following order:

1. `--cc=<path>` explicitly specified (persistently cached to `.axc_cc_cache`);
2. Environment variable `AX_CC`;
3. axc.exe's own directory and its `bin/`/`gcc/bin/`/`clang/bin/` subdirectories;
4. System PATH;
5. Fall back to bare `"gcc"`.

**Cross build** (`--target=<spec>`) requires the **target platform's cross toolchain**. Note the distinction: a cross toolchain is not just a C compiler; it is a collection of "C compiler + binutils (as/ld/ar) + target platform C standard library (newlib/glibc/musl)". axc directly invokes two of these programs: `<triple>-gcc` (compile + link) and `<prefix>ar` (`--kind=static` archiving).

Known targets:

| spec | Triple | Category |
|------|--------|----------|
| `arm` / `armv7` / `armv7m` | `arm-none-eabi` | Bare metal (auto `--freestanding`) |
| `riscv` / `riscv64` | `riscv64-unknown-elf` | Bare metal |
| `riscv32` | `riscv32-unknown-elf` | Bare metal |
| `aarch64` | `aarch64-none-elf` | Bare metal |
| `aarch64-linux` | `aarch64-linux-gnu` | Hosted (Linux) |
| `arm-linux` | `arm-linux-gnueabihf` | Hosted (Linux) |

Cross toolchain discovery order: `AXC_CROSS_GCC` env var → `<prefix>gcc` in PATH → axc.exe's own directory and `gcc-<triple>/bin`, `<triple>/bin` subdirectories. `--gcc-prefix=` may override the prefix, or `--cc=` may directly specify.

Runtime/standard library .o caches for cross targets are isolated per target (`dist/obj/<platform>/<triple>/`); run `axc compile-core --target=<spec>` to precompile before first use. Host and cross caches are not mixed.

**Bare-metal targets use the AX_FREESTANDING runtime subset** (no threads/filesystem/network/time OS primitives); artifacts must run on target hardware or emulators (qemu etc.).

**Self-check**: run `axc doctor` (host) or `axc doctor --target=<spec>` (cross) if unsure whether the environment is ready; it reports compiler, ar, release directory, and .o cache status item by item, with install/fix guidance for missing items. The ar lookup rule matches build-time `--kind=static` exactly (`find_ar_near_cc`): derive the actual release prefix from the gcc filename (compatible with xPack aliases such as `riscv-none-elf-ar.exe`), gcc's own directory actual prefix → canonical prefix → bare name, then PATH fallback; when gcc matches via alias, doctor appends a hint like `[release alias prefix …]`.

```
$ axc doctor --target=arm
Target: arm (bare metal), toolchain prefix arm-none-eabi-

✓ C compiler    D:\...\gcc-arm-none-eabi\bin\arm-none-eabi-gcc.exe (Arm GNU Toolchain 14.3.Rel1 ...)
✓ Archiver ar   D:\...\gcc-arm-none-eabi\bin\arm-none-eabi-ar.exe
✓ Runtime source   axc/rtc
✓ Stdlib bridge header D:\...\dist\axc/lib
✓ Runtime cache   D:\...\dist\obj\win\arm-none-eabi\rtc (22 .o)
✓ Stdlib cache   D:\...\dist\obj\win\arm-none-eabi\lib (51 .o)

Self-check passed (6 items)
```

Want a "unzip and go" experience? Besides the main release, a separate toolchain package (e.g. `axc-tools-win64-arm.7z`) can be distributed; unzip it into axc.exe's directory and the existing discovery logic will pick it up automatically, no config changes needed.

### Environment Variables

| Variable | Meaning |
|----------|---------|
| `AXC_OBJ_DIR` | Precompiled cache root directory. axc looks up `rt/obj` and `stdlib/obj` (axrt runtime and standard library .o caches) under this directory first. User `.o` caches no longer use this variable; they are stored under the `cache/` subdirectory of the user project directory. Falls back to upward search from axc.exe's location if unset. Used to deploy the compiler and cache in different directories |
| `AXC_CC` / `CC` | Specify C compiler path (`AXC_CC` takes priority) |
| `AXC_LANG` | Diagnostic message language (`en` / `zh`) |

---

### 1.4 axlang Core Tenets

axlang follows four core tenets as absolute bottom lines for language design and implementation; no feature, extension, or optimization may violate them:

#### 1.4.1 No Runtime Garbage Collection

axlang is a systems programming language that **does not introduce runtime garbage collection (Runtime GC)**:

- **No GC thread**: The runtime contains no background garbage collection thread and no STW (Stop-The-World) pauses.
- **No reference counting**: Object lifecycles are explicitly controlled by the program; no automatic retain/release is inserted.
- **Common memory fully automatic**: `string`, arrays, `map`, `result`, `object`, `drop T*` etc. regular local variables are automatically released by the compiler when leaving scope; users don't need to manually call `free` (`free()` is abolished, calling it reports `W2001`).
- **Arena is an advanced optional feature**: `Arena` / `ArenaRef<T>` is a region allocator (one-time bump allocation, batch release), for advanced users who need manual control over memory lifecycle (e.g., batch temporary object allocation, embedded scenarios). Ordinary users don't need to use it; if there are special needs, embedded C code can be used instead (see §5.5.4).
- **Compile-time ownership**: `move` semantics zero out the source variable at compile time (arrays `len=0,data=NULL`, objects `NULL`), preventing double free, with zero runtime overhead.
- **Link-time dead code elimination**: Compilation uses `-ffunction-sections -fdata-sections -Wl,--gc-sections`, deleting only never-called function sections; this is a compiler/linker optimization and **does not affect runtime behavior**.

```
ax
// Common usage: automatic release, no manual memory management needed
var s = "hello"
var arr = [1, 2, 3]

// Advanced usage: Arena (optional, ordinary users don't need it)
arena = ax_arena_create()
defer ax_arena_free(arena)
```

#### 1.4.2 Memory Safety

- **Static type system**: Type errors caught at compile time, eliminating runtime type confusion.
- **Move semantics**: Prevent double free and use-after-free.
- **defer guaranteed release**: Guarantees resources are released when scope exits, preventing leaks.
- **Compile-time ownership analysis**: Zero runtime overhead, no runtime check overhead.

#### 1.4.3 Extreme Performance

- **Single exe approx. 1.1 MB, zero runtime dependencies**: Start and run immediately, no runtime environment required.
- **Standard C11 code generation**: Compiled by system gcc, fully utilizing backend optimizations, using no GCC/Clang extensions.
- **Function-level sections + link-time GC**: `-ffunction-sections -fdata-sections -Wl,--gc-sections` removes unreferenced code sections.
- **Standard library precompiled `.o` cache**: Users link directly against precompiled `.o` at compile time, no need to recompile the standard library every time.
- **No GC thread, no reference counting**: Zero runtime pauses, zero extra overhead.

#### 1.4.4 Simple Syntax, Easy to Learn

- **C-style declarations**: Only `Type name;` is supported (e.g. `int x;`, `void draw();`); `name: Type;` or `var name: Type = ...` are not supported.
- **Minimal keywords**: About 43 keywords, longest-match operators, intuitive syntax structures.
- **One file = one module**: Module path mirrors directory structure; `import a.b` corresponds to `a/b.ax`.
- **Precise diagnostics**: Error messages precisely point to line and column; supports text/JSON diagnostic formats.
- **Self-documenting**: Code is documentation; reading code reveals intent without needing a thick manual.

---

## 2. Lexical Rules

### 2.1 Source Normalization

- Source code must be UTF-8 encoded.
- `\r\n` and `\r` are normalized to `\n`.
- Optional BOM (`\u{feff}`) is stripped.
- Column numbers are calculated by **Unicode code point**, not by bytes, to avoid wrong column numbers for Chinese content.

### 2.2 Whitespace and Comments

- Whitespace characters: spaces, tabs, `\u{0b}`, `\u{0c}` are all skipped.
- Newline `\n` produces an `NL` token, serving as a statement separator.
- Line comment: `//` to end of line.
- Block comment: `/* ... */`, supports nesting. Newlines inside block comments still produce `NEWLINE`.

### 2.3 Keywords (42 total)

| Group | Keywords |
|-------|----------|
| Declaration | `var` `const` `class` `struct` `union` `interface` `override` `this` `enum` `type` |
| Control flow | `if` `else` `for` `in` `match` `case` `default` `return` `try` `catch` `finally` `throw` `defer` `import` |
| Visibility | `private` `static` `as` `break` `continue` |
| FFI / Special | `extern` `unsafe` `macro` `with` `abstract` `export` `final` `ref` `is` `fn` `async` `await` |
| Concurrency | `go` `select` |

`true` / `false` / `null` are **not keywords**: lexically `IDENT`, preset by the compiler as built-in literals (boolean / null, see §3.3), semantically equivalent to built-in constants, but cannot be used as declaration names (`E2001` G-7). This follows the same pattern as §2.4 reserved type names: no keyword slot, preset by the compiler at parser / sema level. `alignof` / `sizeof` are likewise preset built-in functions (lexically `IDENT`, handled as built-in functions semantically), no longer occupying keyword slots.

#### 2.3.1 `async` / `await` Asynchronous Programming (P6)

axlang supports `async` functions and `await` expressions for asynchronous operations. Unlike `go` goroutine concurrency, `async`/`await` is based on `Future<T>` handles; `await` suspends the current coroutine until the Future completes, **without blocking the OS thread**.

##### `async` Function

```ax
async int fetchData() {
    int result = await loadRemote()
    return result
}
```

- `async` modifier declares an async function; the return type is automatically wrapped as `Future<T>` handle
- `async void` returns `Future<Void>`, `return;` needs no value
- `await` can only appear inside an `async` function body

##### `await` Expression

```ax
int value = await fetchData()
```

- `await` can only appear inside an `async` function body (sema check, otherwise error)
- `await expr` evaluates `expr`; if `expr` has type `Future<T>`, it unpacks to `T`
- `await` suspends the current coroutine until the Future completes, without blocking the OS thread

##### Difference from `go` Concurrency

| Feature | Syntax | Semantics | Use Case |
|---------|--------|-----------|----------|
| `go` concurrency | `go f()` | Fire-and-forget, new thread, no result wait | Background tasks, producer/consumer, no sync return value needed |
| `async`/`await` | `async fn` / `await` | Returns `Future<T>`, `await` gets result | Scenarios needing async return values |

They coexist: `go` suits background tasks; `async`/`await` suits scenarios needing async return values.

### 2.4 Reserved Type Names

Lexically `IDENT`, semantically built-in types in the root module, cannot be redeclared:

```
bool byte int int64 int8 int16 int32 uint uint64 uint8 uint16 uint32
float float64 float32 decimal string object void result error
func map Self range Rounding Arena ArenaRef
```

### 2.5 Identifier Rules

- Only `[A-Za-z_][A-Za-z0-9_]*` is allowed; non-ASCII characters are not allowed.
- `_` as a standalone identifier (discard value) can be used to ignore.
- Naming style: member names (methods / fields / enum members / etc.) are **strongly recommended camelCase**; the compiler does not enforce this, no longer reports `E3043`.

### 2.6 Operators (longest match)

| Operator | Meaning |
|----------|---------|
| `..=` `..` | Range (closed range / half-open range) |
| `?.` `??` | Safe access / null coalescing |
| `<<` `>>` | Shift |
| `<=` `>=` `==` `!=` | Relational / equality |
| `&&` `||` | Logical AND / OR (conditional usage see §3.3.4) |
| `+=` `-=` `*=` `/=` `%=` | Compound assignment |
| `=>` | match branch arrow |
| `++` `--` | Increment / decrement (statement-level only) |
| `+` `-` `*` `/` `%` `&` `\|` `^` `~` `!` `<` `>` | Arithmetic / bitwise / unary |
| `=` `?` `:` `.` `,` `;` `(` `)` `[` `]` `{` `}` `@` | Separators and markers |
| `<-` | Channel send/receive (`ch <- v` send, `v = <-ch` receive, expression `<-ch` receive) |
| `:=` | ~~Short variable declaration (`name := init`）~~ **已废除**：请使用 `var name = init`（类型推断）或 `Type name = init`（C 风格显式类型，§3.2.1） |

### 2.7 Literals

| Type | Syntax | Description |
|------|--------|-------------|
| Integer | `123` `0x1F` `0b1010` `0o17` | Supports `_` separator, no leading-zero decimal |
| Float | `3.14` `1.5e2` `3.14f32` | Unsuffixed float literal is `float` (32-bit single precision, C `float`); `f32`/`F32` suffix explicitly `float32` (equal to `float`); `float64` is 64-bit double precision (C `double`) |
| Decimal | `19.99d` | `d`/`D` suffix is `decimal` (fixed-point currency type) |
| Boolean | `true` `false` | |
| Null | `null` | |
| String | `"hello"` `r"raw"` `"""multi"""` | Supports escapes `\n \t \r \\ \" \0 \u{xxxx}` |
| String interpolation | `"val={x:.2}"` | Interpolation fragments support `:.N` decimal-place format |

### 2.8 String Escapes

| Escape | Meaning |
|--------|---------|
| `\n` | Newline |
| `\t` | Tab |
| `\r` | Carriage return |
| `\\` | Backslash |
| `\"` | Double quote |
| `\0` | NUL |
| `\u{1-6 hex digits}` | Unicode code point (U+0000 ~ U+10FFFF, excluding surrogate area) |

Single quote `'` is not a string delimiter; one character is just a length-1 `string`, please use double quotes.

### 2.9 Attributes

`@` followed by attribute name. Function / method attributes: `@pure` `@nothrow` `@nogc` `@deprecated`, `@os`, `@arch`, plus symbol-control attributes `@inline` `@noinline` `@cold`, `@section("name")` `@weak` (stackable; emitted via C layer `AX_ATTR` macro guard, downgraded to empty under strict C11).

**Operator overloading is not supported.** ax does not provide `@alias("operator+")` or any operator overloading mechanism. Use ordinary functions instead (e.g. `add(a, b)` instead of `a + b` for custom types).


Variable attribute `@volatile`: modifies a global or local variable, adds `volatile` qualifier before the generated C type (C11 standard keyword, effective for all compilers), applicable to peripheral registers, interrupt/thread shared flags and other scenarios where compiler cache optimization is prohibited. Can be written as module-level `@volatile int g = 0;` or function-local `@volatile int x = 0;`. `@volatile` accepts no parameters, cannot be stacked with `@mmio`, cannot be used for function/type declarations (`E3060`). Memory-mapped registers please use `@mmio(addr)` — it itself generates `(*(volatile T*)(addr))`.

Variable attribute `@threadLocal`: modifies a global or local variable, generates C11 `_Thread_local` — each thread holds an independent copy, non-interfering, applicable to per-thread independent counters, caches, error states, etc. Block-scoped TLS variables are initialized once per thread at first execution reaching the declaration, therefore local `@threadLocal` initial value must be scalar compile-time constants (int/bool/float literals or constant expressions, `E3060`). `@threadLocal` accepts no parameters, cannot be stacked with `@volatile`/`@mmio`, cannot be used for function/type declarations.

Atomic memory order (`std.atomic`): in addition to fixed seq_cst `addInt`/`loadInt`/`storeInt`/`compareAndSwapInt`, the Ord series primitives accept explicit memory order parameters: `addIntOrd(addr, delta, order)`, `loadIntOrd(addr, order)`, `storeIntOrd(addr, val, order)`, `compareAndSwapIntOrd(addr, old, replacement, order)`. Memory order constants are `atomic.ordRelaxed`/`ordAcquire`/`ordRelease`/`ordAcqRel`/`ordSeqCst` (corresponding to C11 memory_order enum values). Typical usage: producer `storeIntOrd(&flag, 1, atomic.ordRelease)` publishes writes, consumer `loadIntOrd(&flag, atomic.ordAcquire)` synchronizes and sees all prior writes; counting-only scenarios can use `ordRelaxed` to reduce overhead. Illegal order values are normalized to seq_cst at runtime.

Built-in test framework: add `@test` attribute before a function to mark it as a test case (signature must be `void()`, otherwise `E3060`). Run with `axc test file.ax` — the compiler generates a test runner that sequentially executes all `@test` functions, each first prints `[RUN] name`, after passing prints `[ok] name`; assertion failure stops immediately and exits with code 1. Assertions use `std.assert` module: `assertTrue(cond, msg)`, `assertFalse(cond, msg)`, `assertEqInt(actual, expected, msg)`, `assertEqStr(actual, expected, msg)`, failure prints `ASSERT FAILED` details (with expected/actual values). A file can contain both `main` (executed as normal program by `axc run`) and other functions.

Function attribute `@simd` (B3, vectorization-friendly): marks that numeric operations inside the function body emit **bare C operators** (bypassing wrapper functions with overflow checks / position parameters such as `ax_add_i64` / `ax_fadd`), enabling the compiler under `-O2` to auto-vectorize fixed-length array loops — x86 generates SSE (`paddd` / `addps`), ARM generates NEON, LoongArch generates LSX, no intrinsics, no GNU extensions, cross-ISA generic. Typical usage:

```
@simd
int vadd(int n) {
    int[16] a = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
    int[16] b = [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 160]
    int[16] c = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    for i in 0..n { c[i] = a[i] + b[i] }
    return c[0] + c[n-1]
}
```

Key points: loop bound should be a runtime value (constant calls like `vadd(16)` are folded by GCC and do not reflect vectorization); use fixed-length arrays `T[N]` (emit bare `.v[i]` indexing; variable-length arrays `T[]` go through `ax_arr_at()` checks which block vectorization). `@simd` accepts no parameters (`E3060`); **semantic trade-off**: integer / floating-point arithmetic inside the function does not produce overflow traps, only for hot loops confirmed overflow-free.

Custom allocator (B4, `std.alloc`): switches the underlying of global `ax_alloc` / `ax_calloc` / `ax_free` from malloc/free as a whole to a static bump pool — suitable for embedded fixed memory / frame-loop batch recycle scenarios. `use(size)` (pool memory is malloc'd once by the runtime to build the pool, afterwards pool allocations are zero malloc), `reset()` (O(1) bulk return, single free on bump pool is a no-op), `release()` (restore default malloc/free backend, objects on the pool remain valid). Pool exhaustion triggers R100 (OOM), does not fall back to malloc; after `release()`, scope exit automatically drops objects held on the pool safely (release path identifies pool intervals and skips free). Typical usage:

```ax
import std.alloc;

alloc.use(64 * 1024);        // 64KB pool, afterwards map/string/array allocations all go through pool
var m = ...;                  // pool allocation
alloc.reset();                // frame end O(1) bulk return, pool reusable
alloc.release();              // restore malloc/free (optional)
```

C layer additionally has `ax_alloc_set_backend` (custom alloc / calloc / free three callbacks + ctx) and `ax_bump_use(buffer, size)` (user-provided buffer, pure embedded no-malloc scenarios). Note `use()` is process-level state, should be called once during initialization; `--track-mem` reports pool memory as leaked truthfully (expected behavior).

---

## 3. Syntax Structure

### 3.1 Modules and Files

- One `.ax` file = one module.
- Module path mirrors directory structure: `import a.b` corresponds to `a/b.ax` in the same directory as the entry file.
- Circular imports are compile errors (`E3026`).
- Module-level can only be declarations or `import`, no statements (`E2011`).
- Top-level statements of the entry file are automatically wrapped into an implicit `main` function (`E3024` restriction: top-level cannot declare variables, only `const`).
- Imported files cannot have top-level statements (`E3024`).
- `main` signature must be `int main()` or `int main(string[] args)` (`E3025`).
- One module can only have one `main` (`E3025`).
- `main` can only appear in the program entry file (`E3028`).

### 3.2 Declarations

#### 3.2.1 Variable Declaration

```ax
var x = 42;           // type inference
int y = 10;           // explicit type: type name = value (C style)
int? z = null;        // nullable
var arr = [];         // type inference from empty array literal
var mp = {1: "a"};    // type inference from map literal
```

- `:=` **已废除**：不再识别 `:=` 短变量声明。请使用 `var name = init`（类型推断）或 `Type name = init`（C 风格显式类型，§3.2.1）。
- `var` can be used for local variables and module-level (global variables), syntax unified: `var x = 1`. Module-level `var` generates a global variable, see §3.2.9.
- Variable declaration must have an initializer (`E3002`).
- `var` cannot infer type from `null` (`E4007`).
- Explicit type C-style declaration `Type name = init` now supports composite types: `int[] arr = []`, `int* p = &a`, `int[][] m = [][]`, `map<int,string> mp = {1: "a"}` (§3.2.1).
- Unused local variables report warning `W1005`.

#### 3.2.2 Constant Declaration

```ax
const MAX = 100;
const float PI = 3.14;
```

- `const` initializer must be a constant expression (`E3003`).
- Cannot assign to `const` (`E3005`).
- `const` can be used for local constants and module-level (global constants), syntax unified: `const x = 1`. Module-level `const` is isomorphic to statement-level `const`.

#### 3.2.3 Type Alias

```ax
type MyInt = int;
type Pair<K, V> = map<K, V>;
```

- Type aliases cannot circularly reference (`E3003`).
- Generic aliases supported, invariant.

**Const generic arguments (B1)**: type parameter list can declare `const N` compile-time integer parameters; integer literals at type argument positions are the value of that parameter:

```ax
type Buffer<T, const N> = T[N]
type Matrix<T, const R, const C> = Buffer<T, C>[R]

Buffer<int, 4> b = [1, 2, 3, 4]      // T[N] → int[4] (fixed-length array)
Matrix<int, 2, 3> m = [[1, 2, 3], [4, 5, 6]]
```

- Const values are filled into the generic environment at alias expansion (`expand_alias`), usable as fixed-length array length (`T[N]`), `sizeof` / `alignof`, and any compile-time constant position.
- Different const arguments produce different fixed-length array types (e.g. `Buffer<int, 3>` vs `Buffer<int, 4>`); nested aliases (outer const parameter as inner const argument) are also usable.
- Non-positive integer length follows fixed-length array's `E4004` check. Currently landed scope is type alias form only; struct/class const parameters and const generic function argument inference are not yet covered.

#### 3.2.4 Enum

```ax
enum Color { Red, Green, Blue }
```

- Enum members cannot carry initial values or payloads (`E3031`).
- Duplicate enum member names report `E3044`.
- Enums are `uint32_t`, cannot convert from integers, cannot convert to integers (`E4019`).
- Enum member names **strongly recommended camelCase**, compiler does not enforce this check.

#### 3.2.5 Struct

```ax
struct Point {
    int x;
    int y;
}
```

- Struct members are all public, visibility modifiers cannot be written (`E3011`).
- Structs cannot use `:` (`E3021`): structs are pure value aggregates, cannot inherit or implement.
- Structs cannot declare constructors (`E3033`): structs are pure value aggregates, no birth logic — initialize with `T(field values...)` in declaration order, or `T()` zero-value initialization then assign field by field.
- Struct fields cannot contain class references (including container elements) (`E3023`).
- Struct recursive inline self-containment reports `E3022`.

#### 3.2.6 Class

```ax
class Person : Entity, Drawable {
    string name;
    int age;

    Person(string name, int age) {
        this.name = name;
        this.age = age;
    }

    method greet() {
        return "Hello, " + this.name;
    }
}
```

- Class header: `class [abstract] [final] Name [generics] : Parent, If1, If2 { members }` — `:` after the class name introduces a comma-separated type list; `sema` distinguishes inheritance (`class` → direct base class, at most one, `E3020`) from interface implementation (`interface` → `impls`). Subclass members reference the direct base via `::`（C++ 风格作用域解析），如 `Base::ctor(args)`、`Base::field`、`Base::method(args)`。
- `final` classes cannot be inherited (`E3046`).
- Members default to **`public`**, no visibility modifier needed. Only private members are explicitly written `private`; `protected` is abolished.
- Constructor is declared with the **same name as the class** `Name(params)`, default `public`, cannot write visibility modifiers (`E3011`), cannot be `static` or `override` (`E3011`).
- Classes with fields but no constructor report `E3008`.
- Constructor must assign all fields (`E3009`).
- Duplicate constructor names report `E3010` (a class may declare only one constructor).
- An initializer list `: Base(args)` may only call a direct parent constructor; same-class delegation `: Self(...)` is not supported and reports `E3034`.
- Subclass constructor's first statement must be `Base::ctor(...)` (`E3035`).
- `Base::ctor(...)` can only be used inside subclass constructors (`E3034`).
- `this` can only be used inside class/struct method bodies (`E3034`).
- Static method bodies have no `this` (`E3038`).
- `override` is required when overriding a parent/interface method (`E3017`); `override` signature must match parent class (`E3019`); `override` without corresponding parent or interface method reports `E3016`.
- Abstract methods must be implemented in subclasses (`E3047`).
- Non-abstract classes cannot declare abstract methods (`E3048`).
- Abstract methods cannot be `static` (`E3049`).
- Member names **strongly recommended camelCase**, compiler does not enforce this check.

#### 3.2.7 Interface

```ax
interface Drawable : Resizable {
    void draw();
    float area();
}
```

- Interfaces can only `:` interfaces (`E3019`).
- Method signatures inconsistent with interface report `E3019`.
- Classes must implement all interface methods (`E3019`).
- Interface members cannot have visibility modifiers (`E3011`).
- Interfaces cannot have constructors (`E3032`).
- Interfaces support default method bodies (`MethodSig.default_body`).

#### 3.2.8 External Functions (FFI)

```ax
extern "C" {
    int puts(string s);
    int printf(string fmt, ...);
}
```

- `extern` functions do not support generics (`E3033`).
- Only signature declarations, no function body.
- Calls must be wrapped in `unsafe { ... }` blocks.
- Supports `...` variadic declarations (e.g. `int printf(string fmt, ...);`); see §3.2.10 for call rules.

#### 3.2.9 Global Variables and Global Arrays

Module-level (file top-level) declares global variables/constants using `var` (type inference), `const` (constant), or C-style explicit type declaration (`Type name = init`). The `global` keyword is abolished and no longer used. Global variables are generated at the C layer as `{module_prefix}__{variable name}`, read/written using the same global name, and do not produce `v_<name>` style local variable name conflicts.

```ax
var count = 0;              // scalar global variable, type inferred as int, C layer {prefix}__count
const MAX = 100;            // global constant, compile-time evaluated
int buf[5];                 // fixed-length global array, explicit type, C layer {prefix}__buf[5]
int buf2[sizeof(int)];      // array length can use sizeof constant expression (see §5.3.1)
string name = "ax";         // reference-type global variable, C-style explicit type
int* p = &a;                // pointer global variable, C-style explicit type
map<int,string> mp = {1: "a"}; // generic map global variable, C-style explicit type
```

- `var` may omit the type (inferred), or write an explicit type (e.g. `int buf[5]`)
- C-style explicit type declaration `Type name = init` is also supported (e.g. `string name = "ax"`, `int* p = &a`, `map<int,string> mp = {1: "a"}`), no `var` keyword needed
- `const` initializer must be a constant expression (`E3003`); cannot be reassigned (`E3005`)
- Array suffix `[expr]` can be written as fixed length `int buf[5]`, or compile-time constant expression `int buf[sizeof(int)]`
- Global array index access `buf[i]` generates `{prefix}__buf.v[i]` (consistent with fixed-length array C layer expansion)
- Cross-module access to global variables requires the symbol marked `public`, otherwise `E3013`

#### 3.2.10 Variadic Parameters

Top-level functions, instance methods, static methods, constructors, and `extern "C"` declarations all support appending `...` at the end of the fixed parameter list:

```ax
int sum(int first, ... int rest) {   // named variadic: trailing args packed into int[]
    int t = first
    for int i = 0; i < rest.len(); i++ { t = t + rest[i] }
    return t
}

void trace(...) {                    // bare `...`: 0 fixed params, any args forwarded
    println("trace")
}

class Logger {
    string name
    int level
    Logger(string name, ... int levels) {
        this.name = name
        this.level = levels.len()
    }
    int info(string tag, ... int xs) {
        return xs.len()
    }
    static int warn(string tag, ... int xs) {
        return xs.len()
    }
}

int main() {
    trace()
    trace(1, "x", 3.5)
    println(sum(10, 1, 2, 3))        // 16
    var log = Logger("app", 1, 2)    // packed as levels = [1, 2]
    println(log.level)               // 2
    println(log.info("hi", 1, 2, 3)) // 3
    println(Logger.warn("w", 42))    // 1
    return 0
}
```

- `...` must be the last element of the parameter list; no fixed parameter may follow it (`E2001`).
- Two forms:
  - bare `...`: anonymous variadic parameter, accepts any number of arguments and forwards them verbatim to C `...`. It is **unreadable** inside the body (no `va_arg` builtin); it is meant for declaring and forwarding to external variadic functions (e.g. `extern "C"` `printf`).
  - named `... T name`: packed form. At the call site, arguments beyond the fixed parameter list are type-checked and coerced to the element type `T`, then collected into a temporary array `T[]` passed as the last parameter. Inside the function/method body `name` is an ordinary `T[]` (`name.len()`, `name[i]`, passing it to functions taking `T[]`, etc.); with no extra arguments it is an empty array (`len() == 0`).
- Argument rules: all fixed parameters must be supplied (otherwise `E4031`); named packed positions participate in type checking and coercion (`sum(1, "bad")` reports `E4001`); bare `...` positions are neither checked nor converted.
- `extern "C"` restriction: only anonymous `...` is supported (emitted as C `...`); a named `... T name` in an `extern "C"` declaration reports `E2001`.
- Overloads: variadic functions participate in overload resolution with viable range `[required fixed count, ∞)`; a fixed-arity candidate is preferred over a variadic candidate with the same prefix (`pick(int)` and `pick(int, ... int rest)`: `pick(5)` picks the former, `pick(5, 6, 7)` picks the latter).
- Constructors: named packed variadics are readable in the constructor body (`Logger`'s `levels`); bare `...` constructor arguments remain unreadable and only affect callability and the generated C signature.
- Ownership: trailing arguments of a named packed variadic follow the element type's move rules when packed (reference-typed elements move into the temporary array; strings/numbers are copied by value). The temporary array is released when the caller's scope exits, so source locals remain safe to read after the call.
- Virtual dispatch: a named packed variadic method has `T[]` as its last parameter, so its vtable function pointer is a plain `T[]` parameter (no C `...`); `override` requires parent and child to agree on the variadic flag and parameter types including `T[]` (`E3019`). Bare `...` virtual methods carry `...` in the vtable function pointer.
- Function types: `func(T1, T2, ...) R` denotes a C variadic function type (no fixed parameters: `func(...) R`), emitted as `typedef R (*axfn_xxx)(T1, T2, ...);`. A variadic function used as a value infers a function type with `...`; assigning it to a non-variadic function type reports `E4001` (function signature mismatch). The empty parameter list of `func()` may also be written C-style as `func(void)`; the two are equivalent.
- C backend: bare `...` signatures emit `...` directly (e.g. `static int64_t sum(int64_t p_first, ...)`), forwarding extra arguments verbatim at call sites. Named packed signatures emit a trailing `ax_arr` parameter and call sites pass a temporary `ax_arr_of` array, or `((ax_arr){0, 0, NULL})` when no extra arguments are given.

### 3.3 Expressions

| Expression | Syntax | Description |
|------------|--------|-------------|
| Integer literal | `42` `0xFF` | `int` (64-bit signed) |
| Float literal | `3.14` `3.14f32` | `float` (32-bit single precision) or `float32` (equal to `float`); `float64` is 64-bit double precision |
| Decimal literal | `19.99d` | `decimal` |
| Boolean literal | `true` `false` | `bool` |
| Null literal | `null` | `null` |
| String | `"hello"` | `string` |
| Path | `a.b.c` | Module / type / symbol access |
| this | `this` | Current instance |
| ScopeRes | `Base::member` | Direct base class member access via `::` scope resolution (field / method / ctor) |
| Tuple | `(1, 2)` | Tuple literal |
| Array | `[1, 2, 3]` | Array literal |
| Record | `{k: 1}` | Record literal (keys are identifiers) |
| Call | `f(a, b)` | Function call |
| Method call | `obj.method(a)` | Instance method call |
| Field access | `obj.field` | Field access |
| Safe access | `obj?.field` | Nullable safe access |
| Safe call | `obj?.method(a)` | Nullable safe call |
| Index | `arr[i]` | Array / map index |
| Unary | `-x` `!x` `~x` `&x` `++x` `--x` | Unary operation |
| Binary | `+` `-` `*` `/` `%` `==` `!=` `<` `>` `<=` `>=` `&&` `||` `&` `\|` `^` `<<` `>>` | Binary operation |
| Ternary | `c ? a : b` | Ternary operation (i.e. conditional operator, see §3.3.4) |
| Null coalescing | `a ?? b` | Take left if non-null, otherwise take right |
| Range | `0..10` `0..=10` | Range expression |
| try | `try expr` | `result<T>` implicit expansion |
| if expression | `if c { a } else { b }` | `else` optional, missing path yields zero value (`int` 0 / `string` "") |
| match expression | `match v { ... => ... }` | match as expression |
| Anonymous function | `(int x) { return x; }` | Requires target type (`E4043`) |
| is type query | `is(T == Type)` | Compile-time type query, returns bool |

#### 3.3.1 Operator Precedence and Associativity

The following table reflects the actual parser implementation (`rust/src/frontend/parser.rs`, `parse_expr` and its downstream recursive-descent functions `parse_range`/`parse_ternary`/`parse_coalesce`/`parse_or`/`parse_and`/`parse_equality`/`parse_relational`/`parse_chan_send`/`parse_bitor`/`parse_bitxor`/`parse_bitand`/`parse_shift`/`parse_additive`/`parse_mul`/`parse_unary`/`parse_postfix`), from high to low:

| Precedence | Operators | Description | Associativity | Difference from C |
|------------|-----------|-------------|---------------|-------------------|
| 1 (highest) | `.` `->` `?.` `[]` `()` | Postfix: member access, pointer member access (`a->b` ≡ `(*a).b`), safe member access, indexing, call | Left | Consistent with C |
| 2 | `!` `-` `~` `&` `*` `sizeof` `alignof` `offsetof` `<-ch` | Unary: logical NOT, negation, bitwise NOT, address-of/borrow, deref, compile-time operators, channel receive | Right | No prefix `++/--` (E2010); no unary `+` |
| 3 | `*` `/` `%` | Mul/div/mod | Left | Consistent with C |
| 4 | `+` `-` | Add/sub | Left | Consistent with C |
| 5 | `<<` `>>` | Shift | Left | Consistent with C |
| 6 | `&` | Bitwise AND (binary) | Left | Higher than relational/equality, opposite to C convention |
| 7 | `^` | Bitwise XOR | Left | Same |
| 8 | `\|` | Bitwise OR | Left | Same |
| 9 | `ch <- v` | Channel send (axlang-specific) | Left | C has no such operator |
| 10 | `<` `<=` `>` `>=` | Relational comparison | Left | Chained comparison `a < b < c` forbidden (E4016) |
| 11 | `==` `!=` | Equality | Left | Consistent with C |
| 12 | `&&` | Logical AND | Left | Consistent with C |
| 13 | `\|\|` | Logical OR | Left | Consistent with C |
| 14 | `??` | Null coalescing (axlang-specific, left side nullable) | Right | C has no such operator; between `||` and `?:` |
| 15 | `?:` | Ternary conditional `c ? a : b` | Right | Consistent with C |
| 16 (lowest) | `..` `..=` | Range `lo..hi` / `lo..=hi` (axlang-specific) | Left | C has no such operator; lower than `?:` |

**Assignment `=` / `+=` / `-=` / `*=` / `/=` / `%=` / `??=` is not an expression operator; it is handled at the statement level** (`Stmt::Simple`, `parser.rs` from line 2457), and may only appear as a standalone statement:
- Chained assignment `a = b = c` is not supported (E4001)
- Assignment in `if` / `while` / `for` conditions is forbidden (E4001, use `==` instead)
- Postfix `++` / `--` must be standalone statements and cannot appear inside expressions (E2010)

> ⚠ Note: This table follows the actual parser implementation. `??` (null coalescing) has precedence between `||` and `?:` (`parse_ternary` first calls `parse_coalesce` for `??`, then handles `?:`), which corrects the previous single-line description. Bitwise AND/XOR/OR have higher precedence than relational/equality, opposite to the C convention `relational > equality > bitwise`; `<-` (channel send) sits between bitwise OR and relational. These are pre-existing design differences; aligning with C requires syncing both the parser and this table, and reviewing affected code for semantic changes (proceed with caution, pending decision).

#### 3.3.2 String Concatenation

`+` on both sides must be string (concatenation); please use `{x}{y}` interpolation for numbers (`E4010`).

#### 3.3.3 String Indexing

`s[i]` is supported (returns `string?`); out-of-bounds yields `null`, and compile-time constant out-of-bounds index reports `E4005`. `s.at(i)` is equivalent to `s[i]`.

#### 3.3.4 Conditionals and "Or" Operators (cheat sheet)

> **Terminology mapping**: "ternary" in the §3.3 table is the **conditional operator** `c ? a : b`; "logical AND / OR" in the §2.6 table are `&&` / `||`. If searching by "conditional" or "or" yields nothing, check this section first.

**Three kinds of "or" should not be confused**

| Syntax | Name | Operands | Result | Example |
|--------|------|----------|--------|---------|
| `a \|\| b` | Logical OR | Both sides must be `bool` | `bool` | `false \|\| true` → `true` |
| `a \| b` | Bitwise OR | Integer | Integer | `1 \| 2` → `3` |
| `a ?? b` | Null coalescing | Left side nullable | Same type as left | `null ?? "x"` → `"x"` |

**Conditions must be `bool`** (`E4002`): in `if x`, `x` can only be `bool`, cannot use `int` / `object` as implicit truthiness (different from C).

**Short-circuit evaluation**: `&&` and `||` both short-circuit — `true || f()` does not execute `f()`, `false && f()` does not execute `f()`.

**Two forms of if**

| Form | Syntax | Description |
|------|--------|-------------|
| Statement | `if c { ... } else { ... }` | Condition **forbidden** to add parentheses (`E2016`), branches **must use `{}`** |
| Expression | `if c { a } else { b }` | `else` optional, missing path yields zero value (`int` 0 / `string` "") |

**Curly brace mandatory rule (Rust/Go style)**

- `if` / `else if` / `else` branch bodies **must be wrapped in `{}`**, even for a single statement. Omitting braces reports `E2004` (`if ok return 1` is illegal, must write `if ok { return 1 }`).
- This completely eliminates **dangling else** ambiguity: there will be no `if a then if b then x else y` unclear `else`归属 issue.
- Condition **must not add parentheses**: conditions of `if` / `for` / `match` / `switch` **at the beginning** must not add parentheses — `if (ok)` is illegal, must write `if ok` (`E2016`). Parentheses **inside** condition expressions are not subject to this restriction (e.g. `if a == 1 && (b == 1 || c == 1)` is legal, parentheses only change precedence).
- If `if` appears in **expression position** (right side of assignment etc.), `else` is optional; when omitted, the missing path yields a zero value (`int` 0 / `string` ""): `int x = if ok { 1 } else { 2 }` and `int x = if ok { 1 }` are both legal, the latter gives `x` = `0`.

**Condition-related constraints**

| Constraint | Diagnostic code |
|------------|-----------------|
| Condition operands must be `bool` | `E4002` |
| Comparisons cannot be chained: `1 < x < 3` should be `1 < x && x < 3` | `E4016` |
| `float` cannot use comparison operators | `E4011` |
| if / ternary two branch types must be consistent | `E4013` |
| if / else / for branch bodies must use `{}` | `E2004` |
| Conditions must not add parentheses (if / for / match / switch) | `E2016` |
| if as expression must have `else` | `E2005` |
| `??` left side must be nullable | `E4022` |

**Complete example** (`tests/run/op_cond_test.ax`, verified by `axc check` and `axc run`, exit code 0):

```ax
import std.io
import std.strconv

int sideHits = 0
bool condTrue = true
bool condFalse = false

bool touch() {
    sideHits = sideHits + 1
    return true
}

int main() {
    bool a = false
    bool b = true

    if a || b { io.writeLine("or-in-if: PASS") }           // logical OR as if condition
    if a && b || !a { io.writeLine("and-or-mix: PASS") }   // && precedence higher than ||

    io.writeLine("bit-or: " + strconv.itoa(1 | 2))         // bitwise OR → 3
    io.writeLine("ternary: " + (a ? "T" : "F"))            // ternary (conditional operator) → F

    string? opt = null
    io.writeLine("coalesce: " + (opt ?? "fallback"))       // null coalescing → fallback

    string ie = if b { "yes" } else { "no" }               // if expression → yes
    io.writeLine("if-expr: " + ie)

    sideHits = 0
    bool sc = condTrue || touch()                          // short-circuit: right side not executed
    io.writeLine("short-circuit: hits=" + strconv.itoa(sideHits) + " val=" + strconv.formatBool(sc))

    sideHits = 0
    bool sc2 = condFalse || touch()                        // non-short-circuit: right side executes
    io.writeLine("no-short-circuit: hits=" + strconv.itoa(sideHits) + " val=" + strconv.formatBool(sc2))

    return 0
}
```

**Expected output**

```
or-in-if: PASS
and-or-mix: PASS
bit-or: 3
ternary: F
coalesce: fallback
if-expr: yes
short-circuit: hits=0 val=true
no-short-circuit: hits=1 val=true
```

### 3.4 Statements

| Statement | Syntax | Description |
|-----------|--------|-------------|
| Block | `{ ... }` | Statement block |
| Variable declaration | `var x = 1;` | Local variable |
| Constant | `const X = 1;` | Local constant |
| Expression / assignment | `x = 1; x += 1;` | Assignment, postfix ++/-- |
| if | `if c { } else { }` | Conditional branch |
| match | `match v { ... }` | Pattern matching |
| for | `for i in 0..10 { }` | Loop |
| return | `return expr;` | Return |
| throw | `throw error.Variant(msg);` | Throw error |
| try / catch / finally | `try { } catch (e) { } finally { }` | Error handling |
| defer | `defer f();` | Deferred call |
| break | `break;` | Break out of loop |
| continue | `continue;` | Continue loop |
| switch | `switch e { case ... }` | Branch selection (aligned with Go, see 3.4.5) |
| unsafe | `unsafe { }` | Unsafe block |
| go | `go f();` | Go-style concurrency: launch `f()` in a new thread, fire-and-forget |
| chan op | `ch <- v` / `v = <-ch` | Channel send/receive: send value to channel / receive from channel and assign |

#### 3.4.1 for Loop Variants

```ax
for i in 0..10 { }           // range loop (half-open)
for i in 0..=10 { }          // range loop (closed interval)
for i in arr { }             // iterate array
for (k, v) in m { }          // iterate map (key-value pairs)
for i in (0..100).Step(2) { } // with step (Range.Step)
for ok { }                    // conditional loop (equivalent to old `while ok { }`), condition must not be parenthesized
```

- `for` loop has three forms:
  - **Iteration loop**: `for v in iter { }` / `for k, v in m { }`, supports array, map, string, range only (`E4025`).
  - **Conditional loop**: `for cond { }`, condition must be a boolean expression, must not be parenthesized (`E2016`), equivalent to the abolished `while cond { }`.
- Cannot modify length during iteration (`E4026`).
- `(k, v) in` can only iterate map (`E4025`).
- `break` / `continue` not inside a loop reports `E6009`.
- `break` / `continue` will break out of try blocks (finally does not execute, `E6013`).

#### 3.4.2 try / catch / finally

```ax
try {
    let f = try file.open("a.txt");
} catch (error e) {
    println("error: " + e.msg);
} catch (error.NotFound e) {
    println("not found");
} catch (NotFound e) {
    println("not found");        // equivalent to `catch (error.NotFound e)`, omitting `error.` prefix
} catch (Invalid e) {
    println("invalid");          // omitting `error.` prefix, variant name written directly
} finally {
    cleanup();
}
```

- `try` can stand alone (without `catch`/`finally`); errors propagate upward automatically; `E2001` is no longer raised in this scenario.
- `catch` capture type must be `error` or `error.Variant` (variant name validated by sema; unknown variant reports `E3027`). The `error.` prefix may be omitted, e.g. `catch (NotFound e)` is equivalent to `catch (error.NotFound e)`, `catch (Invalid e)` is equivalent to `catch (error.Invalid e)`.
- `catch (error e)` catches all errors, subsequent catch never executes (`E6012`).
- `catch (error.X ...)` duplicate reports `E6012`.
- `throw` can only appear inside functions returning `result<...>` or inside try blocks (main excepted, `E6010`).
- `try` can only apply to `result<T>` (`E6011`).
- `nothrow` functions cannot `throw` (`E6014`).
- `try` binding is tightest: nothing after `.` or `[` can follow `try` (`E2009`).

#### 3.4.3 defer

```ax
defer file.close();
defer println("cleanup");
```

- `defer` must be followed by a call (`E2013`).
- Runs on scope exit, including the throwing path (consistent with Go's `defer`).
- To distinguish success/failure paths, read the compiler-builtin boolean flag `ax_scope_ok` inside the deferred function (`false` on `throw`, restored to `true` after `catch`):
  - `if (ax_scope_ok) { ... }`: runs only on the success path
  - `if (!ax_scope_ok) { ... }`: runs only on the failure path
- The `scope` keyword and `defer scope(...)` form have been removed (`E2016`).
- The `defer(ok)` / `defer(fail)` syntax has been removed; use the `ax_scope_ok` check above instead.

#### 3.4.4 match Patterns

| Pattern | Syntax | Description |
|---------|--------|-------------|
| Literal | `1`, `"a"`, `true` | Literal match |
| Range | `1..5`, `1..=5` | Range match (int only, both ends must be constants, lower ≤ upper) |
| Enum | `Color.Red` | Enum variant match |
| Result | `ok(x)`, `fail(e)` | result destructure pattern |
| Type | `Type x` | Type pattern (class or interface, `object` must have `_` branch) |
| Wildcard | `_` | Match anything |
| Binding | `x` | Bind to variable |
| Multi-value | `1,3,6 =>` | Any one matches |

- match non-exhaustive reports `E6001`.
- match branch type inconsistency reports `E4014`.
- match as expression branches cannot be void (`E6007`).
- `_` followed by further branches is unreachable (`E6006`).
- Type pattern cannot be interface (use concrete type, `E4001`).
- match on `object` must have `_` branch (`E6002`).

#### 3.4.5 switch Statements (Go-aligned)

**Value switch**:

```ax
switch expr {              // condition must not add parentheses (E2016)
    case v1, v2, ...: { ... }   // multi-value case, any one matches
    case expr: { ... }           // any expression evaluation (function calls, arithmetic, etc.)
    default: { ... }             // fallback, at most one
}

// expression-less switch (equivalent to if chain)
switch {
    case cond1: { ... }
    case cond2: { ... }
    default: { ... }
}
```

- Supported condition expression types: `int`, `string`, `bool`, `enum`, `result`.
- `int` / `enum` with all cases as int literals generates C native `switch` statement (optimal performance).
- Otherwise degrades to if chain (`sv == expr` / `ax_str_eq(sv, expr)`, multi-value uses `||`).
- Each case has implicit `break`; `fallthrough` only allowed on int/enum C switch path, other paths report `E4040`.
- Multiple `default` reports `E4029`.
- `case` value type mismatch with condition expression reports `E4030`.
- Duplicate int literal `case` values report `E4031`.
- Expression-less switch `case` conditions must be `bool`, otherwise `E4030`.

**Type switch** (match by runtime type tag):

```ax
switch obj {             // obj must be object or class / named type; condition must not add parentheses (E2016)
    case TypeName binding: { ... }  // tag match then ax_unbox_* unpack to binding variable
    case TypeName: { ... }           // type judgment only, no binding variable
    default: { ... }
}
```

- Condition expression must be `object` or class / named type, otherwise `E4028`.
- Expression-less type switch reports `E4028`.
- `case value:` (Pat::Lit) inside type switch reports `E4030`.
- `fallthrough` inside type switch reports `E4040`.
- Multi-value type `case` cannot carry binding variables, reports `E4030`.
- Only built-in types in `RESERVED_TYPES` (`string` / `int` / `bool` etc.) supported as `Pat::Type`; user-defined class names processed as value expressions.

Keywords: `switch`, `case`, `default`, `fallthrough`.

#### 3.4.6 Go-style concurrency (`go` statement, `<-` channel operator)

**`go` statement**: launch a new thread to execute a function call, fire-and-forget, equivalent to the underlying `ax_thread_create` without join.

```ax
go foo();          // execute foo() in a new thread
go bar(1, 2);      // concurrent call with arguments
```

- `go` must be followed by a function call (`E2013`).
- The launched function signature must be `void(object)` or `void()`; arguments are auto-adapted.
- No handle is returned and it cannot be joined; for synchronization, use channels or atomic variables inside the launched function to notify the main thread.

**`<-` channel operator**: bidirectional syntax, direction inferred from operand types.

```ax
ch <- v;           // send: send v to channel ch (ch is Channel type)
v = <-ch;           // receive: receive a value from channel ch and assign to v (ch is Channel type)
int x = <-ch;      // expression form: receive a value from channel ch as an expression result
ch <- v            // expression form: send v to channel ch, as part of a larger expression or standalone statement
```

- Left operand is Channel → send (`ch <- v`); right operand is Channel → receive (`ch` in `v = <-ch`).
- Channel element type is `int`.
- Expression form `<-ch` can be used in any expression position, returns `int`.
- Expression form `ch <- v` can be used in any expression position, returns `int` (send result code, 0 means success).
- Sending to a full buffered channel blocks; receiving from an empty channel blocks; receiving from a closed channel returns 0.

#### 3.5 Patterns

| Pattern | Syntax |
|---------|--------|
| Lit | `1`, `"a"` |
| Range | `1..5` |
| Enum | `Color.Red` |
| Result | `ok(x)`, `fail(e)` |
| Type | `Type x` |
| Wild | `_` |
| Bind | `x` |
| Multi | `1,3,6` |

---

## 4. Type System

### 4.1 Base Types

| Type | C mapping | Description |
|------|-----------|-------------|
| `bool` | `bool` | Boolean |
| `byte` | `uint8_t` | Byte (uint8 alias) |
| `int` / `int64` | `int64_t` | 64-bit signed integer |
| `int8` / `int16` / `int32` | `int8_t` / `int16_t` / `int32_t` | Fixed-width integers |
| `uint` / `uint64` | `uint64_t` | 64-bit unsigned integer |
| `uint8` / `uint16` / `uint32` | `uint8_t` / `uint16_t` / `uint32_t` | Fixed-width unsigned |
| `float` | `float` | 32-bit single-precision float (4 bytes), unsuffixed literal or `f32`/`F32` suffix, C layer `float` |
| `float64` | `double` | 64-bit double-precision float (8 bytes), C layer `double` |
| `float32` | `float` | 32-bit single-precision float (4 bytes), equal to `float`, literal suffix `f32`/`F32` |
| `decimal` | `ax_dec` | Fixed-point decimal, suitable for amounts, literal suffix `d`/`D` |
| `string` | `ax_str` | UTF-8 string |
| `object` | `ax_box*` | Boxed reference type |
| `void` | `void` | Empty type: only allowed as function return type, `void*` base type, and the sole empty-parameter marker `(void)` (C compatibility, see below) |
| `null` | — | Null literal |
| `never` | — | Never-return type |
| `range` | `int64_t` | Range type (for header only) |
| `error` | `ax_err` | Error type |
| `func` | `axfn_*` | Function type |
| `map` | `ax_map` | Map type |
| `Self` | — | Current class / struct / interface |
| `ArenaRef<T>` | `T*` | Arena-managed reference |

#### Valid positions of `void`

`void` means "no value", allowed only in three positions:

1. **Function / method return type**: `void writeLine(string s)` — returns normally but produces no value.
2. **`void*` base type**: C interoperability (`void*` cannot be dereferenced or used for pointer arithmetic).
3. **Empty parameter-list marker (C compatibility)**: when `void` is the sole element of a parameter list it is equivalent to an empty parameter list — `f(void)` ≡ `f()`, `func(void) R` ≡ `func() R`, `main(void)` ≡ `main()` — so C declarations and definitions can be transcribed directly (applies to top-level functions, methods, static methods, constructors, `extern "C"` declarations, and abstract methods). `void` must stand alone: it cannot name a parameter (`void v`) and cannot be combined with other parameters (`f(int a, void)`, `func(void, int)`), both report `E4007`; `f(void, int)` with a comma after `void` reports `E2001` at the syntax stage.

All other "value-needed" positions report `E4007`. The criterion is **recursive**: `T[]`, `(T, U)`, `map<K, V>`, `T?`, `result<T>`, `Box<T>` containing `void` inside are all rejected wholesale; no separate check needed for newly added composite types; generic arguments are intercepted at the materialization entry (instantiation absorbs arguments into signatures, upper layers no longer see `void`).

```ax
extern "C" {
    void* malloc(int size);         // legal: return type is void* (C interop)
    int getpid(void);               // legal: sole `void` ≡ empty parameter list, C-style
}
int legacy(void)       // legal: equivalent to `int legacy()`
func(void) int fp      // legal: equivalent to `func() int`
void f(void v)         // E4007: parameter is value position (void cannot name a parameter)
int g(int a, void)     // E4007: void must be the sole element of the parameter list
struct S { void x }    // E4007: field is value position
void[] a = []          // E4007: array element is value position
void x = 5             // E4007: local variable is value position
void g = 5             // E4007: global variable is value position
const void c = 5       // E4007: constant is value position
Box<void> b            // E4007: generic argument is value position
func(void, int) f      // E4007: function type parameter position
// func(int) void legal: function type return position
```

`void` expressions also **cannot be used as values** in operations or assignments: `int x = f()` (f returns void) both report `E4001` — initializer expression has no value.

Difference from `never`: `void` is "returns normally but no value", code after function call is reachable; `never` is "control flow does not return" (`panic` / `unreachable` / infinite loop), code after is unreachable. `never` is not open for user writing.

### 4.2 Composite Types

| Type | Syntax | C mapping |
|------|--------|-----------|
| Array | `T[]` | `ax_arr` |
| Fixed-length array | `T[N]` | `axfix_T_N` |
| Map | `map<K, V>` | `ax_map` |
| Tuple | `(T1, T2)` | `axtup_*` |
| Record | `{k: T, ...}` | `axrec_*` |
| Nullable | `T?` | `axopt_T` |
| Result | `result<T>` | `axres_T` |
| Func | `func(P...) R` / `func(P..., ...) R` | `axfn_*` |

### 4.3 Type Assignability (`assignable`)

Single entry point for whole-project type judgment: `types.rs` `assignable(src, dst, ctx, allow_unbox)`.

**Implicit conversion rules**:

1. Same type direct assignment: `Yes`
2. `Unknown` / `Never` compatible with any type: `Yes`
3. `null` assignable to nullable types: `Yes`
4. Non-nullable → nullable: automatic nullwrap (`Conv("nullwrap")`)
5. Nullable → non-nullable: not implicitly allowed, must check null first (`No`)
6. Scalar boxing to `object`: `box` (boxable scalars: `bool` `int` `float` `float32` `decimal` `string`)
7. `object` unboxing: automatic unboxing allowed only at P1..P8 positions (`allow_unbox`)
8. Subclass → parent class: upcast `Yes`
9. Parent class → subclass: downcast `Conv("downcast")`
10. Class implements interface: assign to interface type `Yes`
11. `float32` → `float`: implicit widening `Conv("f32_to_f64")` (C layer float auto-promoted to double)
12. Fixed-length arrays cannot directly assign to variable-length arrays (`C-16`, needs element-by-element copy)
13. No implicit conversion between numeric types (needs explicit conversion, `E4003`)

**Prohibited conversions**:

- `bool` has no conversion with other types (`E5001`)
- `float` cannot directly convert to `decimal` (`C-6`, use `decimal.Parse(s)`)
- `string` cannot use `string(x)` conversion, use `x.toString()`
- Enums cannot convert from integers, cannot convert to integers (`E4019`)
- `record` cannot box to `object` (`E4029`)

### 4.4 Nullable Type `T?`

- `T?` means nullable T.
- `null` can only be assigned to nullable types or reference types (`E4001`).
- Nullable values cannot directly use `.` member access; must check null first or use `?.` (`E4022`).
- `??` left side must be nullable (`E4022`).
- Nullable values cannot directly add format specifier `:.N`; check null and extract before formatting (`E4030`).
- `void?` is invalid.

### 4.5 Result Type `result<T>`

- `result<T>` means a computation that may succeed (`ok`) or fail (`fail`).
- `throw error.Variant(msg)` throws an error, function needs to return `result<...>`.
- `try expr` implicitly expands `result<T>`, early returns on failure.
- `match` can use `ok(x)` / `fail(e)` patterns to destructure.
- `fail` needs 1 argument (`E4031`).
- `ok` needs 1 argument (`E4031`).

### 4.6 Boxing and Unboxing

- `BOXABLE_SCALARS = ["bool", "int", "float", "float32", "decimal", "string"]`
- `boxable` also includes `Array`, `Map`, `Named` (class instances).
- `unboxable` includes the above scalars, `Array`, `Map`, `Nullable`, `Named`.

---

## 5. Semantic Rules

### 5.1 Scope and Visibility

- Visibility modifiers: only `private`. (`public` is no longer a keyword; symbols default to public; `protected` is abolished.)
- Class members missing visibility modifier default to **`public`** — no modifier needed; only write `private` for private members.
- `private` only visible within the class itself (`E3013`).
- Cross-module use of non-public symbols reports `E3013`.
- Symbols within a file default **`public`**, only write `private` explicitly for private symbols (`E3030`).
- Interface members cannot have visibility modifiers (`E3011`).
- Struct members cannot have visibility modifiers (all public, `E3011`).

### 5.2 Naming Conventions (camelCase, advisory not enforced)

- Member names (methods, fields, enum members, etc.) are **strongly recommended camelCase**, compiler does not enforce this check, no longer reports `E3043`.
- Not in check scope: type names, module-level functions, local variables, parameters, constants.
- Module function calls (e.g. `utils.add(2, 3)`) are not affected by member naming rules, only need to match standard library member names registered in `module_sig` (e.g. `io.readLine`, `math.abs`).

### 5.3 Constant Folding

- Compile-time evaluable expressions undergo constant folding.
- Division by zero, overflow, etc. in constant expressions report `E4009`.

### 5.3.1 Compile-time Assert `static_assert` (B2)

Syntax: `static_assert(condition[, "failure message"])`, usable at top level and inside function bodies, statement terminated by newline (top-level `;` optional).

- Condition must be a compile-time constant expression (boolean / integer): literals, `const` references, binary / ternary operations, `alignof(T)`, string `.Len()` etc. are all usable (shared `eval_const` evaluator with `const` initializers); runtime variables as conditions report `E3061`.
- Evaluation as false directly fails compilation, reports `E6016` (same code as existing `const bool _check = condition;` compile-time assert), message given in second argument. Message must be pure text string literal (interpolation not accepted, otherwise `E3061`).
- `static_assert` generates no runtime code — it is a pure compile-time check point.

Example:

```
const int BUF_SIZE = 64
static_assert(BUF_SIZE > 16, "Buffer cannot be too small")
static_assert(alignof(int) == 8)

int main() {
    static_assert(BUF_SIZE % 8 == 0, "Must be a multiple of 8")
    return 0
}
```

Boundary: `sizeof` and `offsetof(Type, field)` values depend on target platform layout (decided by C compiler), currently not participating in `eval_const` folding, therefore **cannot be used as `static_assert` conditions**; but usable in compile-time constant length contexts, e.g. `int buf[sizeof(int)]` (evaluated by C compiler at code generation stage). `alignof(T)` is folded directly by the Rust frontend. Full `comptime` function execution not yet implemented.

**Built-in function family**: `sizeof(Type|expr)`, `alignof(Type|expr)` and `offsetof(Type, field)` are built-in functions; they do not take part in ordinary function lookup or overload resolution. Semantic analysis dispatches by name inside `check_call`, stores the argument type in a slot, and code generation emits `sizeof(CType)` / `_Alignof(CType)` / `offsetof(CType, f_field)` based on `ckind`; the argument expression itself is never evaluated at runtime, so there is zero call overhead. `offsetof` has been moved out of keywords. `sizeof` / `alignof` accept type syntax as an argument (e.g. `sizeof(int*)`, `sizeof(Box<int>)`), which the ordinary expression parser cannot carry, so both remain reserved words lexically with dedicated parsing, and are treated as built-in functions semantically only. Both type and expression forms are supported; disambiguation follows C semantics "type-first + variable fallback": a parenthesized `sizeof(X)` / `alignof(X)` is first tried as a type — if `X` is a defined type (builtin scalar or user type), its size/alignment is used; if `X` is not a defined type but is a variable/global/const name, it falls back to the expression form using `X`'s type; if neither, `X` is resolved as a type (reporting `E3003` if undefined). When a variable and type share the same name, the parenthesized form is treated as a type.

### 5.4 Implicit Conversion Positions P1..P8

Automatic unboxing only allowed at P1..P8 positions.

### 5.5 Ownership and Borrowing Rules

axlang absorbs Rust's ownership and borrowing ideas in design, strictly checks memory safety at compile time, zero runtime overhead. All rules are verified line by line by the compiler at compile time; violators directly report errors, programs cannot pass compilation.

#### 5.5.1 Core Principles

**Single Ownership**

Each piece of memory has only one "owner" at any given time. The same resource cannot have multiple independent owners.

**Move Semantics**

Variable assignment, passing as function arguments (except arrays, see §5.5.2), or as return values transfers ownership to the receiver; source variable is zeroed and cannot be read or used again.

**Borrow Checking**

Borrowing with `&` prefix obtains temporary access rights but not ownership. The compiler verifies at compile time: borrows cannot outlive the borrowed object's lifetime (no dangling, no escaping); at the same time, for the same data either only one mutable access or any number of immutable borrows, the two cannot coexist.

**Compile-time strict check, zero runtime overhead**

All ownership and borrowing rules are verified at compile time; no reference counting, GC, or runtime checks inserted at runtime. This is fully consistent with the §1.4.1 no-runtime-GC iron law.

#### 5.5.2 Ownership Transfer (Move)

After variable declaration and initialization, it owns its memory. Ownership transfers in the following situations:

| Situation | Example | Result |
|-----------|---------|--------|
| Variable assignment | `var b = a;` | `a`'s ownership transfers to `b`, `a` zeroed |
| Function argument (non-array) | `foo(a);` | `a`'s ownership transfers to parameter, `a` zeroed |
| Function/method/constructor argument (array) | `sort.ints(arr);` / `Bag(arr);` | Passed as a borrowed view, no move; caller retains ownership, `arr` remains usable |
| Function return | `return a;` | `a`'s ownership transfers to caller, `a` zeroed |

**Zeroing rule**: After being moved, arrays become `len=0, data=NULL`, objects become `NULL`, scalar types (int/float/bool etc.) copy by value, not affected by move.

**Prohibited use of moved variables**: Zeroed variables cannot be read, address-taken, or used as arguments, otherwise `E7001` (moved value cannot be used).

**Array argument exception**: Arrays (`T[]` / `T[N]`) passed as function arguments (including method and constructor arguments) use borrowed-view semantics and do not move. The parameter does not own the underlying buffer and never frees it; the caller retains ownership, so the source variable stays readable and can be passed repeatedly. Element mutations through the parameter are visible to the caller; rebinding the parameter to a new array does not affect the caller.

**Copying borrowed-view sources**: Array parameters and global arrays do not exclusively own their buffers (the former shares it with the caller, the latter is reclaimed at program exit). Therefore, when used as a declaration initializer, assignment RHS, or return value, the compiler does not zero them via move; it inserts a deep copy producing an independent buffer. Otherwise the source would be zeroed or the shared buffer would dangle / be double-freed. Typical paths: `this.data = d` (a constructor storing an array parameter into a heap field), `int[] y = xs; return y;`, and returning an array parameter.

Variable assignment (`var b = a` where `a` is a local array) and returning a local array (`return a`) still follow move semantics.

```ax
var arr = [1, 2, 3];
var arr2 = arr;        // arr's ownership transfers to arr2, arr zeroed
println(arr);          // E7001: arr already moved, cannot be used

sort.ints(arr2);       // array argument passed as borrowed view, no move
println(arr2[0]);      // valid: arr2 still owned by caller and reusable
```

#### 5.5.3 Borrowing

Use `&` prefix operator to borrow a variable, without obtaining ownership, only obtaining temporary access rights.

**Call-site `ref` prefix**: When a parameter is declared as `ref T` (or `ref const T`), the call site may also write `ref x` (mutable borrow by default, equivalent to `&mut x`), `ref mut x` (equivalent to `&mut x`), or `ref const x` (equivalent to `&x`), keeping call syntax symmetric with the declaration — e.g. `io.readLine(ref line)` matches `int readLine(ref string out)`. The borrow lasts only for the calling statement and does not transfer ownership, so the source variable remains usable afterwards.

**Borrowing rules**:

| Rule | Description | Violation diagnostic |
|------|-------------|---------------------|
| Borrowing does not transfer ownership | Borrowed variable still held by original owner, can continue to be used | — |
| `&` only applies to writable places | Variables, fields, array elements | `E7007` |
| `&` as prefix operator | e.g. `&arr`, `&obj.field` | — |
| Borrow cannot be return value | Function cannot return reference pointing to borrowed object | `E7003` |
| Borrow cannot be bound to independent variable | Cannot bind `&x` to a variable for long-term holding | `E7003` |
| Borrow cannot be stored in containers | Cannot store in arrays, maps, struct fields, etc. | `E7003` |
| Borrow cannot outlive borrowed object's lifetime | Borrow cannot exceed borrowed variable's scope | `E7003` / `E7010` |
| Cannot take mutable borrow of const | `const` variables only support immutable borrowing | `E7009` |
| Returning local variable reference dangles | Reference invalidated after local variable scope ends | `E7010` |
| Cannot move / write during borrow | Original variable cannot be moved or modified while borrowed | `E7004` |
| Copy type borrowing redundant | Basic scalars copy by value, `&` meaningless | `W1003` |

**Simultaneous borrow mutual exclusion**: For the same data, either only one mutable access or any number of immutable borrows, the two cannot coexist. Violation reports `E7002` (multiple borrows).

```ax
var arr = [1, 2, 3];
var r1 = &arr;   // immutable borrow
var r2 = &arr;   // OK, multiple immutable borrows allowed
// arr[0] = 9;   // E7004: cannot modify while borrowed
```

#### 5.5.4 Arena and ArenaRef

- `arena.Alloc` only accepts reference types (class instances) (`E7005`).
- `ArenaRef<T>` represents arena-managed reference, cannot escape arena scope (`E7006`).

---

## 6. Standard Library

axlang standard library is divided into two layers, **strictly mutually exclusive, must not coexist**:

1. **Compiler built-in modules** (7): Cannot be independently implemented in pure ax syntax, long retained in compiler Rust end built-in, codegen hardcodes axrt calls. Does not involve any `.ax` source under `axc/std/`.
2. **Standard library modules** (16): Written in ax syntax, located under `axc/std/`, pre-transpiled to standard C, participates in compilation via gcc. ax layer only wraps axrt C runtime primitives, calls via `extern "C"`, does not introduce ax compiler built-in capabilities.

### 6.1 Compiler Built-in Modules (INTERNAL_BUILTINS, 7 total)

The following 7 modules are built-in at compiler Rust end, no `.ax` source under `axc/std/`, codegen hardcodes axrt calls. Used directly with bare module names, no `import` needed:

| Module | Function | Signature | Description |
|--------|----------|-----------|-------------|
| db | `query(sql)` | `(string) -> result<Row>` | Database query (planned, needs runtime type reflection / database driver design) |
| fmt | `print(s)` | `(string) -> void` | Outputs string to standard output, no newline |
| fmt | `println(s)` | `(string) -> void` | Outputs string to standard output with newline |
| fmt | `printf(format, args...)` | `(string, any...) -> void` | Formatted output, compile-time placeholder checking (%d/%f/%s/%.Nf/%t/%v/%%) |
| fmt | `sprintf(format, args...)` | `(string, any...) -> string` | Formats and returns string |
| fmt | `sprint(args...)` | `(any...) -> string` | Formats any arguments into string and returns |
| fmt | `fprintf(w, format, args...)` | `(File, string, any...) -> int` | Writes formatted content to file handle |
| fmt | `errorf(format, args...)` | `(string, any...) -> error` | Formats error info and returns error |
| fmt | `scanf(format, args...)` | `(string, any...) -> int` | Reads from stdin by format |
| log | `print(args...)` | multiple args -> void | Prints log to standard output |
| log | `printf(fmt, args...)` | `(string, ...) -> void` | Formatted log |
| log | `fatal(args...)` | multiple args -> void | Fatal log, terminates process after output |
| maps | `*` | — | Map collection utility functions (planned, runtime type reflection related) |
| reflect | `typeOf(o)` | `(object) -> string` | Compile-time type query, returns static type display name |
| reflect | `numField(o)` | `(object) -> int` | Struct field count |
| sort | `ints(arr)` | `(int[]) -> void` | Sorts int array ascending |
| sort | `strings(arr)` | `(string[]) -> void` | Sorts string array ascending |
| sort | `float64s(arr)` | `(float[]) -> void` | Sorts float array ascending |
| sort | `intsAreSorted(arr)` | `(int[]) -> bool` | Checks if int array is sorted |
| sort | `stringsAreSorted(arr)` | `(string[]) -> bool` | Checks if string array is sorted |
| sort | `searchInts(arr, x)` | `(int[], int) -> int` | Binary search int |
| sort | `searchStrings(arr, x)` | `(string[], string) -> int` | Binary search string |
| sort | `slice(arr, cmp)` | `(object[], func(int,int)int) -> void` | Generic slice sort |
| sort | `sliceStable(arr, cmp)` | `(object[], func(int,int)int) -> void` | Stable generic slice sort |
| unique | `Handle[T]` | Generic type | Unique handle type |

### 6.2 Standard Library Modules (STDLIB_MODULES, 16 total)

All modules located under `axc/std/`, written in ax syntax, call axrt C primitives via `extern "C"` + `unsafe`:

| Module | File | Corresponding C runtime |
|--------|------|------------------------|
| std.string | `string.ax` | `axc/rtc/string/axrt_str.c` |
| std.file | `file.ax` | `axc/rtc/file/axrt_file.c` |
| std.sync | `sync.ax` | `axc/rtc/sync/axrt_sync.c` |
| std.atomic | `atomic.ax` | `axc/rtc/atomic/axrt_atomic.c` |
| std.io | `io.ax` | `axc/rtc/io/axrt_io.c` |
| std.json | `json.ax` | `axc/rtc/json/axrt_json.c` |
| std.os | `os.ax` | `axc/rtc/os/axrt_os.c` |
| std.strconv | `strconv.ax` | `axc/rtc/string/axrt_strconv.c` |
| std.math | `math.ax` | `axc/rtc/math/axrt_math.c` |
| std.errors | `errors.ax` | `axc/rtc/errors/axrt_errors.c` |
| std.time | `time.ax` | `axc/rtc/time/axrt_time.c` |
| std.rand | `rand.ax` | `axc/rtc/rand/axrt_rand.c` |
| std.bytes | `bytes.ax` | `axc/rtc/bytes/axrt_bytes.c` |
| std.bufio | `bufio.ax` | `axc/rtc/bytes/axrt_bufio.c` |
| std.csv | `csv.ax` | `axc/rtc/csv/axrt_csv.c` |
| std.filepath | `filepath.ax` | `axc/rtc/file/axrt_filepath.c` |

**Exported function naming**: camelCase style (e.g. `readLine`, `writeLine`). ax layer function names always use camelCase.

**Example (std/io.ax)**:

```ax
extern "C" {
    int ax_read_line(ref string out);
    void ax_write_stdout(string s);
}

int readLine(ref string out) {
    unsafe {
        return ax_read_line(out)
    }
}

void write(string s) {
    unsafe {
        ax_write_stdout(s)
    }
}
```

ax caller side: `io.readLine(ref line)`, `io.writeLine("hello")`.

---

## 7. fmt Module and Formatted Output

### 7.1 fmt Module (built-in module)

`fmt` is a compiler built-in module (`INTERNAL_BUILTINS`, no `axc/std/fmt.ax`), **no need to `import std.fmt`**, directly call with bare module name `fmt`. Strictly mutually exclusive with standard library modules, must not coexist.

| Function | Signature | Description |
|----------|-----------|-------------|
| `fmt.print` | `(string) -> void` | Outputs string to standard output, no newline |
| `fmt.println` | `(string) -> void` | Outputs string to standard output with newline |
| `fmt.printf` | `(string, any...) -> void` | Formatted output, compile-time placeholder checking (%d/%f/%s/%.Nf/%t/%v/%%) |
| `fmt.sprintf` | `(string, any...) -> string` | Formats and returns string |
| `fmt.sprint` | `(any...) -> string` | Formats any arguments into string and returns |
| `fmt.fprintf` | `(File, string, any...) -> int` | Writes formatted content to file handle |
| `fmt.errorf` | `(string, any...) -> error` | Formats error info and returns error |
| `fmt.scanf` | `(string, any...) -> int` | Reads from stdin by format |

### 7.2 Format Placeholders

The first argument of `fmt.printf` / `fmt.sprintf` / `fmt.fprintf` / `fmt.errorf` / `fmt.scanf` is the format string; the compiler checks placeholders against argument types at compile time, mismatch reports `E4032` (format string / placeholder error) or `E4031` (argument count error).

| Placeholder | Meaning | Example |
|-------------|---------|---------|
| `%d` | Signed integer (int/int64/fixed-width integers) | `fmt.printf("count = %d\n", 42)` |
| `%f` | Float (float/float64, default 6 decimals) | `fmt.printf("pi = %f\n", 3.14159)` |
| `%.Nf` | Float retaining N decimals | `fmt.printf("pi = %.2f\n", 3.14159)` |
| `%s` | String | `fmt.printf("name = %s\n", "axlang")` |
| `%t` | Boolean | `fmt.printf("flag = %t\n", true)` |
| `%v` | Generic value (auto-formatted by type) | `fmt.printf("val = %v\n", x)` |
| `%%` | Literal `%` | `fmt.printf("100%%\n")` |

### 7.3 Formatted Output Example

```ax
var pi = 3.14159
var count = 42
var name = "axlang"

fmt.print("hello\n")                   // output without newline
fmt.println("world")                   // output with newline
fmt.printf("pi = %.2f\n", pi)          // output: pi = 3.14
fmt.printf("count = %d\n", count)      // output: count = 42
fmt.printf("name = %s\n", name)        // output: name = axlang
var s = fmt.sprintf("price = %.2f\n", 19.99d)
fmt.print(s)
```

String interpolation (§2.7) can also be used for simple formatting, e.g. `fmt.print("pi = {pi:.2}\n")`, equivalent to `%.2f` placeholder; choose either as needed.

---

## 8. Diagnostics

### 8.1 Diagnostic Classification

| Prefix | Meaning | Example |
|--------|---------|---------|
| E1xxx | Lexical errors | E1001 no leading zero |
| E2xxx | Syntax errors | E2001 expected token |
| E3xxx | Semantic errors (naming / visibility / module) | E3003 undefined identifier |
| E4xxx | Type errors | E4001 type mismatch, E4003 no implicit conversion |
| E5xxx | Conversion / object errors | E5001 bool no conversion, E5002 object not directly usable |
| E6xxx | Control flow / match errors | E6001 match non-exhaustive, E6010 throw location |
| E7xxx | Ownership / borrow errors | E7001 used after move, E7003 borrow escapes |
| W1xxx | Warnings | W1005 unused local variable |

### 8.2 Major Diagnostics (partial list, complete list see `docs/ERRORS.md`)

| Code | Chinese meaning | English meaning |
|------|-----------------|-----------------|
| E1001 | No leading-zero decimal | leading-zero decimal not allowed |
| E1002 | Single quote is not string delimiter | single quote not string delimiter |
| E1003 | String / comment not closed | string/comment not closed |
| E1004 | Invalid escape sequence | invalid escape sequence |
| E1005 | Invalid numeric literal | invalid numeric literal |
| E1006 | Invalid character | invalid character |
| E1007 | Invalid Unicode code point | invalid Unicode code point |
| E1008 | Interpolation not closed or empty | unclosed/empty interpolation |
| E2001 | Syntax expects missing token | expected token missing |
| E2002 | Statement must end with newline or ; | statement must end with newline or ; |
| E2003 | Operator cannot start line | operator cannot start line |
| E2004 | Must be wrapped in {} | must be wrapped in {} |
| E2005 | if as expression needs else | **Obsoleted (v0.0.32)**: `else` optional, missing path yields zero value |
| E2006 | Function has path without return | function has path without return |
| E2009 | . or [ cannot follow try | . or [ cannot follow try |
| E2010 | Can only stand alone | can only stand alone |
| E2011 | Only declarations / imports at module level | only declarations/imports at module level |
| E2012 | Class instantiation without constructor | class instantiation without constructor |
| E2013 | defer must be followed by call | defer must be followed by call |
| E2014 | No loop label named xxx | no loop label named xxx |
| E2018 | Macro expansion recursion exceeds depth limit (64 layers) | macro expansion depth exceeded (`MAX_MACRO_DEPTH=64`, recursive macros report this error instead of axc hanging) |
| E2025 | Block nesting depth exceeds 1024 | block nesting depth exceeds 1024 (`MAX_BLOCK_DEPTH=1024`, reports this error instead of a compiler-thread stack overflow) |
| E3001 | Variable shadows outer | variable shadows outer |
| E3002 | Variable declaration needs initializer | variable declaration needs initializer |
| E3003 | Undefined identifier / type / member, or type definition cycle | undefined identifier/type/member, or type definition cycle (`type A = B; type B = A;` / `type A = A;`) |
| E3004 | Duplicate declaration | duplicate declaration |
| E3005 | Cannot assign to const | cannot assign to const |
| E3006 | var only for locals | var only for locals |
| E3007 | Fields cannot have initializers | fields cannot have initializers |
| E3008 | Class has fields but no constructor | class has fields but no constructor |
| E3009 | Constructor never assigns field | constructor never assigns field |
| E3010 | Duplicate constructor name | duplicate constructor name |
| E3011 | Modifier error | modifier order/visibility error |
| E3013 | Visibility error | not public / private |
| E3016 | override has no matching parent | override has no matching parent |
| E3017 | override not marked | override not marked |
| E3018 | Name conflict | name conflict |
| E3019 | interface signature mismatch | interface signature mismatch |
| E3020 | a class can only inherit one parent class | a class can only inherit one parent class |
| E3021 | struct cannot use `:` | struct cannot use `:` |
| E3022 | struct recursively contains itself | struct recursively contains itself |
| E3023 | struct field cannot contain class ref | struct field cannot contain class ref |
| E3024 | Variables not at module level | variables not at module level |
| E3025 | Main signature issues | main signature issues |
| E3026 | Circular import | circular import |
| E3027 | Module not found | module not found |
| E3028 | main only in entry file | main only in entry file |
| E3029 | Unknown attribute | unknown attribute |
| E3030 | Module has no public member | module has no public member |
| E3031 | Enum members no initializers | enum members no initializers |
| E3032 | Interface no constructor | interface cannot have constructor |
| E3034 | Base::member / Base::ctor usage error | Base::member / Base::ctor usage error |
| E3035 | First stmt must be Base::ctor(...) | first stmt must be Base::ctor(...) |
| E3036 | static / override not for fields | static / override not for fields |
| E3037 | (reserved) | (reserved, no longer used) |
| E3038 | No this in static method | no this in static method |
| E3039 | Module name conflicts with built-in | module name conflicts with built-in |
| E3040 | Import name conflict | import name conflict |
| E3041 | Main vs top-level statements | main vs top-level statements |
| E3042 | Ambiguous exported type | ambiguous exported type |
| E3043 | ~~Member names must be camelCase~~ **Abolished**: compiler no longer enforces camelCase checks on user-defined member names | ~~member names must be camelCase~~ |
| E3044 | Duplicate enum member | duplicate enum member |
| E3045 | Ambiguous named import | ambiguous named import |
| E3046 | Cannot inherit final class | cannot inherit final class |
| E3047 | Abstract method not implemented | abstract method not implemented |
| E3048 | Non-abstract class no abstract method | non-abstract class no abstract method |
| E3049 | Abstract method cannot be static | abstract method cannot be static |
| E4001 | Type mismatch | type mismatch |
| E4002 | Operand / condition must be bool | operand / condition must be bool |
| E4003 | No implicit conversion | no implicit conversion |
| E4004 | Array length must be constant | array length must be constant |
| E4005 | Array index out of bounds | array index out of bounds |
| E4006 | string no index access | **Obsoleted (v0.0.32)**: `s[i]` supported, returns `string?` |
| E4007 | Cannot infer type | cannot infer type |
| E4008 | Record key error | record key error |
| E4009 | Operator type error | operator type error |
| E4010 | + both sides must be string | + both sides must be string |
| E4011 | float cannot use comparison | float cannot use comparison |
| E4012 | Constant shift out of range | constant shift out of range |
| E4013 | Branch type mismatch | branch type mismatch |
| E4014 | match arm type mismatch | match arm type mismatch |
| E4015 | ?? right type not assignable | ?? right type not assignable |
| E4016 | Comparisons cannot chain | comparisons cannot chain |
| E4017 | Does not implement Comparable | does not implement Comparable |
| E4018 | map key constraints | map key constraints |
| E4019 | Enum no numeric conversion | enum no numeric conversion |
| E4020 | Tuples do not support op | tuples do not support op |
| E4022 | Left side must be nullable | left side must be nullable |
| E4024 | Function values do not support op | function values do not support op |
| E4025 | Not iterable | not iterable |
| E4026 | Cannot modify length during iteration | cannot modify length during iteration |
| E4027 | Tuple element count mismatch | tuple element count mismatch |
| E4028 | object cannot be indexed | object cannot be indexed |
| E4029 | record cannot box to object | record cannot box to object |
| E4030 | nullable cannot take format spec | nullable cannot take format spec |
| E4031 | Wrong argument count | wrong argument count |
| E4032 | Format string / placeholder error | format string / placeholder error |
| E4033 | Record keys must be string literals | record keys must be string literals |
| E4034 | record cannot be arg / return | record cannot be arg / return |
| E4035 | Wrong type argument count | wrong type argument count |
| E4036 | Type param constraint unsatisfied | type param constraint unsatisfied |
| E4037 | Cannot infer type arguments | cannot infer type arguments |
| E4038 | Generic recursion too deep | generic recursion too deep |
| E4039 | Self only inside class / struct / interface | Self only inside class / struct / interface |
| E4041 | Fixed array too large | fixed array too large |
| E4042 | No constructor | no constructor |
| E4043 | Anonymous function needs target type | anonymous function needs target type |
| E4044 | Unsupported format placeholder | unsupported format placeholder |
| E5001 | No conversion between bool and others | no conversion between bool and others |
| E5002 | object cannot be used directly | object cannot be used directly |
| E5003 | Interface only from implementing class | interface only from implementing class |
| E5004 | Type conversion / call error | type conversion / call error |
| E5005 | Takes exactly one argument | takes exactly one argument |
| E5006 | Interpolation does not support type | interpolation does not support type |
| E6001 | match not exhaustive | match not exhaustive |
| E6002 | match on object needs _ arm | match on object needs _ arm |
| E6004 | ok / fail only for result | ok / fail only for result |
| E6005 | Type pattern missing binding | type pattern missing binding |
| E6006 | Unreachable arm | unreachable arm |
| E6007 | match arms cannot be void | match arms cannot be void |
| E6008 | Duplicate loop label | duplicate loop label |
| E6009 | break / continue not in loop | break / continue not in loop |
| E6010 | throw / try location restriction | throw / try location restriction |
| E6011 | try only on result<T> | try only on result<T> |
| E6012 | catch duplicated / all caught | catch duplicated / all caught |
| E6013 | break / continue leaves try | break / continue leaves try |
| E6014 | nothrow cannot throw | nothrow cannot throw |
| E6015 | pure cannot call non-pure | pure cannot call non-pure |
| E6016 | Compile-time assert failed | compile-time assert failed |
| E6017 | @nogc no heap allocation | @nogc no heap allocation |
| E7001 | Moved value cannot be used | moved value cannot be used |
| E7002 | Multiple borrows | multiple borrows |
| E7003 | Borrow cannot escape | borrow cannot escape |
| E7004 | Borrowed cannot be moved / written | borrowed cannot be moved / written |
| E7005 | arena.Alloc only ref types | arena.Alloc only ref types |
| E7006 | ArenaRef cannot escape arena | ArenaRef cannot escape arena |
| E7007 | & only on writable places | & only on writable places |
| E7009 | Mutable borrow of const | mutable borrow of const |
| E7010 | Dangling reference to local | dangling reference to local |
| W1003 | Borrow of copy type redundant | borrow of copy type redundant |
| W1005 | Local variable unused | local variable unused |

### 8.3 Diagnostic Output Format

- **text mode**: 1 line header + 1 line source + 1 line caret pointing to error position.
- **json mode**: JSONL, one JSON object per line, fixed fields: `code`, `msg`, `path`, `line`, `col`, `eline`, `ecol`, `rule`, `severity`, `notes`, `suggestion`.
- Sorting: `(path, line, col, code)`, deduplication: same position same code keeps only first.

---

## 9. Code Generation Conventions

### 9.1 C Type Mapping

| ax type | C type |
|---------|--------|
| `bool` | `bool` |
| `int` / `int64` | `int64_t` |
| `uint` / `uint64` | `uint64_t` |
| `int8` / `uint8` / `int16` / `uint16` / `int32` / `uint32` | `int8_t` / `uint8_t` / `int16_t` / `uint16_t` / `int32_t` / `uint32_t` |
| `float` | `float` |
| `float64` | `double` |
| `float32` | `float` |
| `decimal` | `ax_dec` |
| `string` | `ax_str` |
| `object` | `ax_box*` |
| `void` | `void` |
| `error` | `ax_err` |
| `range` | `int64_t` |
| `enum` | `uint32_t` |
| `T[]` | `ax_arr` |
| `T[N]` | `axfix_T_N` |
| `map<K, V>` | `ax_map` |
| `T?` | `axopt_T` |
| `result<T>` | `axres_T` |
| `func(P...) R` / `func(P..., ...) R` | `axfn_*` (`typedef R (*name)(P...)` / `typedef R (*name)(P..., ...)`) |
| Class instance | `ClassName*` |
| Interface | `Iface_Name` (fat pointer `{obj, vt}`) |
| Struct | `struct Name` |

### 9.2 Class Layout

- Class references at C layer are `T*` pointers.
- Class structure first two fields are fixed as `vt` (vtable pointer) and `__tag` (runtime type tag).
- All instance methods called via vtable; vtable entries' first parameter `void*`, avoiding function pointer type incompatibility.
- Inheritance chain fields flattened "parent class first", ensuring C layout prefix compatibility.

### 9.3 Runtime Type Tags

- Base type tags 1–14: `bool=1`, `int64=2`, `int8=3`, `int16=4`, `int32=9`, `float`/`float64=6`, `float32=15`, `decimal=7`, `string=14`, `uint64=10`, `uint8=11`, `uint16=12`, `uint32=13`.
- Composite types: `1000 + fnv1a32(canonical) % 100000`.

### 9.4 Generated C Source Features

- Pure ASCII; non-ASCII string literals escaped via `cstr()` as `\ooo` octal (avoiding `\x` greedy matching issues).
- Float shortest round-trip representation, supplement `.0` when no decimal point / exponent.
- `#include "axrt.h"` and `#include "axc_stdlib.h"`.
- Temporary variable naming `v_`, parameter naming `p_`, constant naming `k_`.
- Shared library mode (`--kind=shared`): skips main wrapper, exported functions prefixed with `ax_export_`. Output is .dll/.so/.dylib, dynamically loadable and callable by external programs.
- Static library mode (`--kind=static`): skips main wrapper, exported functions prefixed with `ax_export_`. Output is .lib/.a, packaged via ar, statically linkable and callable by external C programs. Source should not contain main function to avoid conflicting with external program entry point.

#### Compile and Link Architecture

- User source files independently compiled into `{filename}.o`, with content hash cache (cached under user project directory's `cache/` subdirectory); source unchanged reuses cached `.o`, no recompilation needed.
- axrt runtime and standard library `.o` directly reused from precompiled cache (`AXC_OBJ_DIR/rt/obj`, `AXC_OBJ_DIR/stdlib/obj`), not participating in hash checking, not recompiled.
- Final artifact linked by gcc from user `.o` + axrt `.o` + standard library `.o` together, no longer merged into single `unit.c` for on-the-fly compilation.

### 9.5 Generic Type Erasure (GTS)

- Reference types at C layer are all pointers, erasable to `void*`; multiple reference types can share the same set of generic code.
- Value types shared by size grouping (`i8` / `i16` / `i32` / `i64`).
- Shared class name rule: `{template name}_{category key}`, e.g. `Box_ref`, `Box_i64`.

### 9.6 C Header Binding (`import C.header`, B5 lightweight)

Syntax: `import C.header("stdio.h")`, can be written in entry file or imported module; duplicate same header automatically deduplicated.

- At C code generation, `#include <header name>` emitted after `#include "axrt.h"` / `#include "axc_stdlib.h"`.
- Header name must be pure text string literal (interpolation not accepted), and only allows alphanumeric and `. _ + - /`, preventing `#include` injection; violators report `E3063`.
- `C.header` is not an ax module — does not participate in module resolution, does not generate `E3027` module not found diagnostic.
- **Declaration authority rule**: As long as any TU (including imported modules) has `C.header`, codegen **no longer emits `extern "C"` function prototypes** — declarations provided by C header files (ax layer signatures and C prototypes often inconsistent, e.g. `int`→`int64_t`, ref→pointer). Still need to declare in ax via `extern "C" { ... }` to pass type checking, but C layer call points directly use header prototypes. If simultaneously needing to link external libraries not providing header files, place them in a separate TU without `C.header`.
- Currently lightweight: only header name pass-through, no bindgen-style C header parsing auto-generating ax declarations; structs / constants still need manual declaration in ax (ax-generated type names have prefix, no conflict with C header same-named structs).

Example:

```
import C.header("math.h")
import std.io
import std.strconv

extern "C" {
    float sqrt(float x);
}

int main() {
    io.writeLine(strconv.formatFloat(sqrt(16.0)))
    return 0
}
```

---

## 10. Memory Management

- ax uses arena allocator for memory management.
- `arena.Alloc` only accepts reference types (class instances).
- `ArenaRef<T>` represents arena-managed reference, cannot escape arena scope.
- Class instances allocated on heap (`ax_calloc`), constructed via `ClassName(args)`.
- Structs passed by value.
- Strings `ax_str` passed by value as structs at C layer.

### 10.1 Ownership and Borrowing (cross-chapter rules)

axlang memory safety core relies on §5.5 ownership and borrowing rules:

- **Single ownership**: Each piece of memory has only one owner at any given time; move semantics at compile time zeroes source variable, preventing double free and use-after-free.
- **Borrow checking**: Immutable borrowing via `&`; compiler verifies at compile time that borrow lifetime does not exceed borrowed object, and immutable borrows do not coexist with mutable access.
- **Compile-time strict check, zero runtime overhead**: All ownership and borrowing rules verified at compile time; runtime inserts no reference counting, GC thread, or runtime checks, fully consistent with §1.4.1 no-runtime-GC iron law.

Ownership / borrowing related diagnostic codes are `E7xxx` segment (see §8.2), including `E7001` (used after move), `E7002` (multiple borrow conflicts), `E7003` (borrow escapes), `E7004` (moved / written while borrowed), `E7007` (`&` applied to non-writable place), `E7009` (const mutable borrow), `E7010` (dangling reference to local variable), `E7011` (dangling pointer to local variable), `E7012` (dereference must be pointer type), `E7031` (non-releasable type), `E7032` (`free` only accepts variable name).

### 10.2 Explicit Release: `free(x)`

ax has no runtime GC; long-running programs that never release will accumulate heap memory continuously. `free(x)` is a built-in function, explicitly releases heap memory currently held by variable:

```ax
int[] a = [1, 2, 3]
free(a)              // release array buffer, pointer zeroed
// Reading a after this reports E7001 (already moved); re-assignment can revive:
a = [4, 5]
println(a.len())     // 2
free(a)
```

**Releasable types and release behavior** (v0.0.31, O-21):

| Type | Release behavior |
|------|------------------|
| `string` | Runtime "owns buffer registry" judgment: buffers allocated by runtime truly released; literals (`"abc"`) and views pointing to others' buffers **automatically degrade to no-op** — never free wrong memory, never double free |
| `T[]` array | Release its own `data`, and recursively release each element (`string[]` releases buffer element by element, `T[][]` recurses into inner arrays) |
| `map<K, V>` | Release string key / value byte buffers and key-value copies entry by entry, then release `entries` / `idx` |
| `object` | Release boxed object body and payload |
| Class instance | Release instance whole block (reference-type heap blocks inside fields not recursively released, fields may be aliased by external variables) |
| Scalar / struct / pointer | Not releasable, reports `E7031` |

**Rules**:

1. **Only works on variable names** (O-21): `free(a)` legal, `free(a[0])`, `free(obj.field)`, `free(f(x))` report `E7032`.
2. **free consumes variable**: after release variable set to Moved; second `free` and any read report `E7001` — double free eliminated at compile time; free inside loop body also caught by two-pass checking. Re-assignment can revive.
3. **string contract**: string is value-semantics read-only view (assignment is shallow copy). If same buffer referenced by multiple variables, after freeing one, **other references cannot be used anymore** (consistent with C free contract); registry guarantees no wrong free, no double free at that time, but reading released buffer is still program error. `free` empties the variable, dangling references degrade to empty string rather than crash.
4. `defer free(x)` usable for "must release when leaving scope" idiom; `defer` expansion order consistent with regular calls.

**Printing and temporary strings**: Temporary strings produced by `println` / `fmt.printf` / string interpolation (call return values, concatenation results) are automatically released by compiler after writing to buffer, no manual management needed; `free` mainly used for long-lived variables and containers inside loops.

---

## 11. Sync with Design Drafts / Specifications

This specification is generated based on compiler v0.0.31 source code, and stays consistent with the following documents:

- `axlang语法设计文稿.md`: §2.7.1 (44 keywords), §3.3 (44 reserved words), §4.1 (float32 type), §8.3 (interface default method body)
- `axlang编译器实现规格书.md`: §1.2 CLI contract, §3.2 Token full set, §3.4 keywords, §7.6 conversion matrix (C-21 float32→float), §12.3 size and alignment
- `CHANGELOG.md`: [0.0.31] entries
- `ARCHITECTURE.md` §8: version history extended to 0.0.31

---

## 12. Example Programs

### 12.1 Hello World

```ax
import std.io;

int main() {
    io.writeLine("Hello, axlang!");
    return 0;
}
```

### 12.2 Variables and Types

```ax
var x = 42;
float y = 3.14;
float32 z = 2.5f32;
decimal money = 19.99d;
string name = "axlang";
int? opt = null;

if opt != null {
    println(opt);
}
```

### 12.3 Classes and Inheritance

```ax
class Animal {
    string name;
    Animal(string name) {
        this.name = name;
    }
    method speak() {
        return "???";
    }
}

class Dog : Animal {
    Dog(string name) {
        Animal::ctor(name);
    }
    override method speak() {
        return "Woof!";
    }
}

int main() {
    var d = Dog("Buddy");
    println(d.speak());
    return 0;
}
```

### 12.4 Error Handling

```ax
import std.file;
import std.io;

int main() {
    var f = try file.readAll("config.txt");
    io.writeLine(f);
    return 0;
}
```

### 12.5 Formatted Output

```ax
int main() {
    var pi = 3.14159;
    var count = 42;
    var name = "axlang";

    fmt.print("hello\n");
    fmt.println("world");
    fmt.printf("pi = %.2f\n", pi);      // output: pi = 3.14
    fmt.printf("count = %d\n", count);  // output: count = 42
    fmt.printf("name = %s\n", name);    // output: name = axlang
    return 0;
}
```

> Note: `fmt` is a compiler built-in module, **no `import std.fmt` needed**, directly use `fmt.printf` / `fmt.println` etc. `fmt.printf` supports compile-time placeholder checking (%d/%f/%s/%.Nf/%t/%v/%%); string interpolation `"{pi:.2}"` can also be used for simple formatting (see §2.7 String Literals).

### 12.6 Multi-file Compilation Example

axc supports passing multiple `.ax` files at once; each file independently compiled into `{filename}.o` (with content hash cache), then all linked together.

**File `dist/samples/utils.ax`** (utility function module):

```ax
int utils_add(int a, int b) {
    return a + b
}

int utils_sub(int a, int b) {
    return a - b
}

string utils_greet(string name) {
    return "hello, " + name
}
```

**File `dist/samples/13_multi_main.ax`** (main entry, imports utils module):

```ax
import std.io
import std.strconv
import utils

int main() {
    io.write("utils_add(10, 3) = ")
    io.writeLine(strconv.itoa(utils.utils_add(10, 3)))
    io.write("utils_sub(10, 3) = ")
    io.writeLine(strconv.itoa(utils.utils_sub(10, 3)))
    io.writeLine(utils.utils_greet("axlang"))
    return 0
}
```

**Compile and run**:

```
axc dist/samples/13_multi_main.ax dist/samples/utils.ax
# Output:
# axc: user file 13_multi_main -> .../dist/samples/cache/13_multi_main.o (cache)
# axc: user file utils -> .../dist/samples/cache/utils.o (cache)
# utils_add(10, 3) = 13
# utils_sub(10, 3) = 7
# hello, axlang
```

**Features**:
- Each `.ax` file independently compiled into independent `.o` translation unit
- `.o` and `.hash` caches under user project directory `cache/` subdirectory (e.g. `dist/samples/cache/`), no longer written to compiler installation directory
- Source unchanged reuses cached `.o`, no recompilation needed
- Supports `--kind=exe` (default), `--kind=shared`, `--kind=static` all artifact types
- Running same command multiple times, second run hits cache, compilation time significantly shortened

---

*This specification is generated from axlang compiler v0.0.31 source code; if there is any discrepancy with actual compiler behavior, the compiler source code prevails.*
