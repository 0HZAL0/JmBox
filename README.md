# JmBox

<img src="src-tauri/icons/128x128.png" alt="JmBox 图标" width="80" height="80">

JmComic 第三方客户端，支持 Windows x64、Windows ARM64 和 Android。可以浏览、搜索和收藏漫画，按章节下载后离线阅读，也可以将已下载的章节导出为 PDF。

[下载安装包](https://github.com/0HZAL0/JmBox/releases) · [主要功能](#主要功能) · [从源码构建](#从源码构建) · [MIT 许可证](LICENSE)

## 下载与安装

| 平台 | 版本 | 安装包 |
| --- | --- | --- |
| Windows x64（Intel / AMD） | [v0.4.0][release] | [EXE 安装包][windows-exe] · [MSI 安装包][windows-msi] |
| Windows ARM64（ARM 处理器） | [v0.4.0][release] | [ARM64 EXE 安装包][windows-arm64] |
| Android ARM64（手机、平板） | [v0.4.0][release] | [ARM64 APK][android-arm64] |
| Android x86_64（模拟器） | [v0.4.0][release] | [x86_64 APK][android-x86] |

Windows 版使用 WebView2 Runtime。可以在「设置 → 系统 → 关于」查看系统类型，选择对应的安装包。v0.4.0 的 Windows 安装包未签名。ARM64 安装包已解包验证程序架构，尚未在 Windows ARM64 设备上测试安装和启动。

Android APK 使用与本仓库 v0.3.1 相同的调试签名，最低安装版本为 Android 7.0（API 24），并支持 Android 15 和 16 KB 内存页。Android 覆盖升级要求新旧 APK 的签名一致。详见 [发布说明][release]。

## 主要功能

- **发现漫画**。首页推荐、分类、连载、每周列表和关键词搜索。在搜索框输入作品编号可直接打开详情。
- **阅读器**。支持竖向滚动、单页、双页和从右往左翻页。竖向阅读可自动接续下一话。可按页续读、添加书签和保存单页图片。有阅读进度时，点详情页「继续阅读」左侧的「从头开始」，可回到第一话第一页。
- **下载和离线阅读**。可暂停、继续、取消和排序下载任务，按需清理已读章节。下载完成后可离线阅读或合并导出 PDF。
- **书架和历史**。查看本地收藏、阅读历史和搜索历史。
- **本地备份**。在设置中用 JSON 导出和恢复书架、阅读历史、页级进度、书签和部分偏好。
- **账号和设置**。支持登录、每日签到、自动登录和自动签到，可切换主题、接口线路和图片源，也可清理图片缓存。

### 下载、离线阅读与导出 PDF

1. 在漫画详情页点「收藏」右侧的「下载」。多章节漫画可以选择要下载的章节。
2. 打开「我的 → 我的下载」查看进度。任务中断或失败时点「继续下载」。
3. 下载完成后点章节旁的「阅读」，即可离线打开。
4. 导出时点漫画标题旁的「导出 PDF」，勾选已下载的章节，然后点「保存 PDF」并选择保存位置。

## 从源码构建

项目使用 Tauri 2、Rust、Vue 3、TypeScript、Vite 和 Tailwind CSS v4。先安装 Bun 1.4 或更新版本和当前稳定版 Rust，再安装目标平台的依赖。见 [Tauri 环境配置](https://v2.tauri.app/start/prerequisites/)。

```bash
git clone https://github.com/0HZAL0/JmBox.git
cd JmBox
bun install --frozen-lockfile
```

### Windows

安装 Visual Studio Build Tools 的「使用 C++ 的桌面开发」工作负载和 WebView2 Runtime。

```bash
bun run tauri dev
bun run tauri build
```

默认构建目录下，EXE 和 MSI 安装包分别位于 `src-tauri/target/release/bundle/nsis/` 和 `src-tauri/target/release/bundle/msi/`。

#### Windows ARM64

在 Visual Studio Installer 中安装「MSVC C++ ARM64 生成工具」和「C++ Clang Compiler for Windows」，并确保 `clang-cl` 可从 `PATH` 调用。参见 [Tauri Windows ARM64 构建说明](https://v2.tauri.app/distribute/windows-installer/#building-for-32-bit-or-arm)。

```bash
rustup target add aarch64-pc-windows-msvc
bun run tauri build --target aarch64-pc-windows-msvc --bundles nsis
```

EXE 安装包位于 `src-tauri/target/aarch64-pc-windows-msvc/release/bundle/nsis/`。

### Android

准备 JDK 21、Android SDK Platform 37、SDK Build-Tools、Platform-Tools 和 NDK `28.2.13676358`。根据安装路径设置 `JAVA_HOME`、`ANDROID_HOME` 和 `NDK_HOME`。

```bash
rustup target add aarch64-linux-android x86_64-linux-android
bun run tauri android build --debug --target aarch64 --apk
bun run tauri android build --debug --target x86_64 --apk
```

APK 位于 `src-tauri/gen/android/app/build/outputs/apk/` 下对应的构建变体目录。在 Windows 上遇到创建符号链接的权限错误时，可启用 [Windows 开发人员模式](https://learn.microsoft.com/en-us/windows/advanced-settings/developer-mode)后重试。

生成 ARM64 正式签名包时，在 `src-tauri/gen/android/keystore.properties` 中设置 `storeFile`、`storePassword`、`keyAlias` 和 `keyPassword`，再运行 `bun run android:build`。该配置文件已被 Git 忽略。

## 上游与许可

本仓库派生自 [Eter-Nights/JmBox](https://github.com/Eter-Nights/JmBox)，沿用 [MIT 许可证](LICENSE)。

[release]: https://github.com/0HZAL0/JmBox/releases/tag/v0.4.0
[windows-exe]: https://github.com/0HZAL0/JmBox/releases/download/v0.4.0/JmBox_0.4.0_x64-setup.exe
[windows-msi]: https://github.com/0HZAL0/JmBox/releases/download/v0.4.0/JmBox_0.4.0_x64_en-US.msi
[windows-arm64]: https://github.com/0HZAL0/JmBox/releases/download/v0.4.0/JmBox_0.4.0_arm64-setup.exe
[android-arm64]: https://github.com/0HZAL0/JmBox/releases/download/v0.4.0/JmBox_0.4.0_Android_ARM64_debug.apk
[android-x86]: https://github.com/0HZAL0/JmBox/releases/download/v0.4.0/JmBox_0.4.0_Android_x86_64_debug.apk
