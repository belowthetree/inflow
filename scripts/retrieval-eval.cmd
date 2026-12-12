@echo off
rem Retrieval-only evaluation runner for M1 T1.4
rem (docs/semantic-layer-and-validation-design.md section 4.1).
rem
rem Captures the 73 fixture items with their expected category / tags, adds a
rem deterministic distractor corpus, disables the four model-driven pipeline
rem stages, writes the expected category / tag entity vectors and scores
rem baseline vs entity-expanded recall@10 of the 30 answerable questions. It
rem writes target\retrieval-eval\report.{json,md}.
rem
rem Resolves the private Rust toolchain (PATH first, then INFOWORLD_TOOLCHAIN,
rem then ..\InfoWorld-toolchain next to this repository), enables the opt-in
rem runner and forwards the options below as INFOWORLD_RETRIEVAL_* variables.
rem
rem Usage:
rem   scripts\retrieval-eval.cmd
rem   scripts\retrieval-eval.cmd --distractors 500
rem   scripts\retrieval-eval.cmd --min-score 0.35
rem   scripts\retrieval-eval.cmd --embedding builtin_onnx --models-dir "%USERPROFILE%\.infoworld\models\embeddings"
setlocal EnableExtensions

rem Capture the script location before any SHIFT: `shift` also moves %0, so a
rem later %~dp0 would resolve against an argument value instead of this file.
set "SCRIPT_DIR=%~dp0"
for %%I in ("%SCRIPT_DIR%..") do set "REPO_ROOT=%%~fI"
for %%I in ("%SCRIPT_DIR%..\..") do set "TOOLCHAIN_ROOT=%%~fI\InfoWorld-toolchain"

set "DISTRACTORS="
set "EMBEDDING="
set "MODELS_DIR="
set "MIN_SCORE="
set "SHOW_USAGE="

:parse
if "%~1"=="" goto parsed
if /i "%~1"=="--distractors" goto parse_distractors
if /i "%~1"=="--embedding" goto parse_embedding
if /i "%~1"=="--models-dir" goto parse_models_dir
if /i "%~1"=="--min-score" goto parse_min_score
if /i "%~1"=="--help" goto parse_help
echo [error] unknown argument: %~1
exit /b 2

:parse_distractors
if "%~2"=="" goto missing_value
set "DISTRACTORS=%~2"
shift
shift
goto parse

:parse_embedding
if "%~2"=="" goto missing_value
if /i not "%~2"=="local_hashing" if /i not "%~2"=="builtin_onnx" goto bad_embedding
set "EMBEDDING=%~2"
shift
shift
goto parse

:parse_models_dir
if "%~2"=="" goto missing_value
set "MODELS_DIR=%~2"
shift
shift
goto parse

:parse_min_score
if "%~2"=="" goto missing_value
set "MIN_SCORE=%~2"
shift
shift
goto parse

:parse_help
set "SHOW_USAGE=1"
shift
goto parse

:missing_value
echo [error] the previous argument needs a value
exit /b 2

:bad_embedding
echo [error] --embedding must be local_hashing or builtin_onnx
exit /b 2

:parsed
if defined SHOW_USAGE goto show_usage

rem --- toolchain ------------------------------------------------------------
set "TOOLCHAIN="
where cargo >nul 2>nul
if not errorlevel 1 goto have_toolchain
if defined INFOWORLD_TOOLCHAIN if exist "%INFOWORLD_TOOLCHAIN%\cargo\bin\cargo.exe" set "TOOLCHAIN=%INFOWORLD_TOOLCHAIN%"
if not defined TOOLCHAIN goto detect_toolchain
goto have_private_toolchain

:detect_toolchain
if exist "%TOOLCHAIN_ROOT%\cargo\bin\cargo.exe" set "TOOLCHAIN=%TOOLCHAIN_ROOT%"
if defined TOOLCHAIN goto have_private_toolchain
echo [error] cargo was not found on PATH and no private toolchain was detected.
echo         Install Rust from https://rustup.rs, set INFOWORLD_TOOLCHAIN, or place
echo         the toolchain at "%TOOLCHAIN_ROOT%".
exit /b 1

:have_private_toolchain
set "CARGO_HOME=%TOOLCHAIN%\cargo"
set "RUSTUP_HOME=%TOOLCHAIN%\rustup"
set "PATH=%TOOLCHAIN%\cargo\bin;%PATH%"
echo [env] using the private Rust toolchain: %TOOLCHAIN%

:have_toolchain
rem --- run ------------------------------------------------------------------
set "INFOWORLD_RETRIEVAL_EVAL=1"
if defined DISTRACTORS set "INFOWORLD_RETRIEVAL_DISTRACTORS=%DISTRACTORS%"
if defined EMBEDDING set "INFOWORLD_RETRIEVAL_EMBEDDING=%EMBEDDING%"
if defined MODELS_DIR set "INFOWORLD_RETRIEVAL_MODELS_DIR=%MODELS_DIR%"
if defined MIN_SCORE set "INFOWORLD_RETRIEVAL_MIN_SCORE=%MIN_SCORE%"

pushd "%REPO_ROOT%"
cargo test -p inflow-core --test retrieval_eval -- --ignored --nocapture
set "STATUS=%errorlevel%"
popd
if not "%STATUS%"=="0" goto failed
echo [ok] report: target\retrieval-eval\report.json and target\retrieval-eval\report.md
if defined INFOWORLD_RETRIEVAL_OUT echo [ok] INFOWORLD_RETRIEVAL_OUT overrides the report directory: %INFOWORLD_RETRIEVAL_OUT%
exit /b 0

:failed
echo [error] retrieval eval failed with exit code %STATUS%
exit /b %STATUS%

:show_usage
echo Usage: scripts\retrieval-eval.cmd [--distractors NUMBER] [--embedding NAME] [--models-dir DIR] [--min-score SCORE]
echo.
echo   --distractors NUMBER  deterministic distractor items, default 2000 (fixed seed)
echo   --embedding NAME      local_hashing (default) or builtin_onnx
echo   --models-dir DIR      model root for builtin_onnx (one ^<model_id^> subdirectory per model)
echo   --min-score SCORE     entity expansion cutoff in 0..=1, default 0.5
echo.
echo Environment: INFOWORLD_RETRIEVAL_EVAL, INFOWORLD_RETRIEVAL_DISTRACTORS,
echo   INFOWORLD_RETRIEVAL_EMBEDDING, INFOWORLD_RETRIEVAL_MODELS_DIR,
echo   INFOWORLD_RETRIEVAL_REQUIRE_MODEL, INFOWORLD_RETRIEVAL_MIN_SCORE,
echo   INFOWORLD_RETRIEVAL_OUT.
exit /b 0
