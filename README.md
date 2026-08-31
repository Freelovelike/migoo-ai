# Migoo 多开

用本机 **Google Chrome** 给 [migoo.ai](https://migoo.ai/) 开多个互不干扰的窗口。每个窗口一份独立配置目录，**Continue with Google 可以正常登录**（不会走 Tauri WebView，也就不会被 Google 拦截）。

## 为什么不是内嵌网页

Google 会拒绝在嵌入式浏览器 / WebView 里做 OAuth（`disallowed_useragent`）。所以这个应用只做控制台：点按钮后拉起真 Chrome。

## 准备

- Windows 10/11
- [Google Chrome](https://www.google.com/chrome/)
- Node.js 18+
- Rust（[rustup](https://rustup.rs/)）
- [Visual Studio 2022 Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)（勾选 “Desktop development with C++”）

## 运行

```bash
npm install
npm run tauri dev
```

打包：

```bash
npm run tauri build
```

安装包在 `src-tauri/target/release/bundle/`。

## 用法

1. 点「新建窗口」（或批量新建）
2. 点「打开窗口」——会启动独立 Chrome 并打开 `https://migoo.ai/`
3. 在 Chrome 里点 **Continue with Google** 登录
4. 每个窗口可登不同 Google 账号；关掉后再开，登录态还在

数据目录：`%APPDATA%\com.migoo.chrome\`（配置列表 + 各窗口的 Chrome 用户数据）。
