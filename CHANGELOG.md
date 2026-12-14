# 更新日志

本文件遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 约定，版本遵循语义化版本（SemVer 2.0）。
发布流水线会在构建时自动提取对应版本章节写入 GitHub Release 说明与 `update-manifest.json`。

## [Unreleased]

## [0.1.6] - 2026-12-14

### 新增
- 基于 GitHub Release 的应用内自动更新系统（Ed25519 离线签名 + SHA-256 校验，支持 NSIS / MSI / 便携版自动替换及正式/预发布双渠道切换）。

## [0.1.5] - 2026-12-14

### 修复
- 修复 GitHub Actions 发布流水线 `release.yml` 在 job 级 `env` 中引用 `runner.temp` 导致工作流校验直接失败的问题，并触发 `v0.1.5` 正式打包发布。

## [0.1.4] - 2026-12-14

### 新增
- 首次打开使用说明新增模型提供商 API 配置与本地运行依赖（向量模型 / Whisper）下载引导步骤。

### 修复
- 修复 GitHub Actions 打包缺少 `DirectML.dll` 的问题：增加 `ORT_CACHE_DIR` 缓存并在 Cargo 缓存命中时自动清理失效 `ort-sys` 产物。

## [0.1.3] - 2026-12-14

### 新增
- 主界面与全局快捷浮窗统一输入台：支持自动识别 / 搜索 / 收入 / 密码模式切换与类密码候选优先确认弹窗。

## [0.1.2] - 2026-12-12

### 变更
- 项目更名为「信息流 / inflow」，发布首个 Windows x64（NSIS / MSI / 便携包）完整版本。
