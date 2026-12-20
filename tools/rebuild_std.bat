@echo off
:: rebuild_std.bat — Rebuild axlang standard library.
:: Usage: After editing stdlib .ax sources, clean dist/axc/lib/gen/ cache,
::        then run axc.exe compile-std to regenerate .c and recompile all .o.
:: Avoids precompile_lib() hitting stale .c cache and linking old symbols.

chcp 65001 >nul
setlocal enabledelayedexpansion

:: Project root is one level up from this script's directory
set "ROOT=%~dp0.."
cd /d "%ROOT%"

if not exist "dist\axc.exe" (
    echo [ERROR] dist\axc.exe not found. Build the compiler first.
    exit /b 1
)

echo [1/2] Cleaning stdlib pre-transpile cache dist\axc\lib\gen\ ...
if exist "dist\axc\lib\gen" (
    rmdir /s /q "dist\axc\lib\gen"
    if errorlevel 1 (
        echo [ERROR] Failed to delete dist\axc\lib\gen. Check for file locks.
        exit /b 1
    )
    echo       deleted.
) else (
    echo       directory does not exist, skip.
)

echo [2/2] Rebuilding stdlib (axc compile-std) ...
dist\axc.exe compile-std
if errorlevel 1 (
    echo [ERROR] compile-std failed, exit code %errorlevel%.
    exit /b %errorlevel%
)

echo [DONE] Stdlib rebuilt. Subsequent axc run/build will use the new cache.
endlocal
