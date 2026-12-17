# 信息流浏览器剪藏扩展（`browser-clipper`）

支持在浏览器中右键图片、选中文字或页面快速收入本地信息流，自动携带当前浏览器 Cookie 与 Referer 获取图片（支持 `data:`、`blob:`、`http(s):` 以及 AVIF / SVG 自动光栅化为 PNG）。

## 界面语言

扩展内置 `_locales/{en,zh_CN,zh_TW,zh_HK}/messages.json`（`default_locale: "en"`），自动跟随浏览器界面语言切换：任意中文浏览器语言（`zh-*`）展示简体中文，其余语言回退英文；其中 `zh_TW` / `zh_HK` 副本由 `node scripts/sync-extension-locales.mjs` 同步维护。

## 安装方式

> 前置条件：桌面端「设置 → 采集与集成 → 浏览器右键剪藏」保持开启（默认开启）。

### Chrome / Edge / Brave / Chromium

1. 打开浏览器扩展管理页（`chrome://extensions` 或 `edge://extensions`）。
2. 开启右上角 **开发者模式**。
3. 在桌面端设置页点击 **打开扩展目录**（或解压发行包内附带的 `inflow-browser-clipper-<version>-chromium.zip`）。
4. 点击 **加载已解压的扩展程序**，选择该扩展目录（使用根目录下的 `manifest.json`）。
5. 内置固定扩展 ID 为 `aighemglggbcphhpfhmagdcjmmlfgdkn`，可直接与本地宿主 `com.inflow.desktop` 通信。

### Firefox

1. 如从发行包安装，可直接解压 `inflow-browser-clipper-<version>-firefox.zip`；如直接加载仓库/扩展目录副本，请将其中的 `manifest.firefox.json` 重命名并覆盖为 `manifest.json`（Firefox 需使用 `background.scripts` 与 `browser_specific_settings.gecko`）。
2. 打开 `about:debugging#/runtime/this-firefox`。
3. 点击 **临时载入附加组件…**，选择该目录中的 `manifest.json`。
