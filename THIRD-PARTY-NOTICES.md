# 代码许可和第三方依赖

Copyright © 2026 RINdo-prime

本项目自有代码采用 **GNU General Public License version 3 only**（`GPL-3.0-only`），见 [LICENSE](LICENSE)。仅 `crates/` 下权利人拥有的 Rust 运行时代码附有[限定链接许可](RUNTIME-LINKING-EXCEPTION.txt)。本声明不改变第三方组件的许可，也不授予游戏内容的使用或再分发权。

## 源码与版本

- [ERA-FFXIV](https://github.com/RINdo-prime/ERA-FFXIV) 的构建步骤见 [BUILD.md](docs/BUILD.md)。各 Rust 组件依赖由 `Cargo.lock` 锁定，Windows 构建输入见 `profiles/build-inputs.sha256.txt`。
- [ME3 0.13.0](https://github.com/garyttierney/me3/tree/v0.13.0) 负责离线加载。Windows 包内的 `tools/me3` 保留上游 MIT 和 Apache-2.0 文本。
- [Smithbox 2.2.6](https://github.com/vawser/Smithbox/tree/d144cc7f85b755665f3291edf1bae847094c1963) 提供 [Andre 与 SoulsFormats](https://github.com/vawser/Smithbox/tree/d144cc7f85b755665f3291edf1bae847094c1963/src/Andre) 及 [HKLib 相关组件](https://github.com/vawser/Smithbox/tree/d144cc7f85b755665f3291edf1bae847094c1963/src/Havok)。合成器在同一进程引用 Andre.SoulsFormats，保留其 GPLv3 文本。Smithbox 和 HKLib 各自的 MIT 声明见[构建器的第三方说明](tools/builder/THIRD-PARTY-NOTICES.txt)。
- 上述说明也记录了 .NET Runtime 10.0.14、ASP.NET Core 10.0.12 的部分组件、DotNext、ZstdNet 及其 Windows x64 原生库、BouncyCastle、CommunityToolkit 和 System.IO.Hashing。导入的上游文件按字节比对。构建时引用的 30 个 Smithbox 文件不随模组 ZIP 或合成器发布。启动器从玩家提供的原始 ZIP 或 Smithbox 官方发行页获取它们。
- [Rust 依赖清单和许可文本](tools/builder/RUST-NOTICES.txt) 包括 [Ironworks](https://github.com/ackwell/ironworks/tree/49bdf0384c7b4390f590e06a80874aee2d7a3bfd)、[hudhook](https://github.com/veeenu/hudhook) 等直接和传递依赖，也列出测试及构建依赖。该清单不表示其中每个包都会链接进最终程序。

## 运行时链接许可与源码获取

- Rust 运行时依赖 [fromsoftware-rs 的固定提交](https://github.com/vswarte/fromsoftware-rs/tree/57023153d786c4b13fe95d9170e6dcd9d35093ea)。上游 Cargo 元数据与所附许可文本存在差异，分发时保留 [MIT NON-AI](https://github.com/vswarte/fromsoftware-rs/blob/57023153d786c4b13fe95d9170e6dcd9d35093ea/LICENSE-MIT-NON-AI) 和 [ASL2 NON-AI](https://github.com/vswarte/fromsoftware-rs/blob/57023153d786c4b13fe95d9170e6dcd9d35093ea/LICENSE-ASL2-NON-AI) 原文，见 Rust 清单第 034 和 035 项。项目权利人依据 GPLv3 第 7 条对上述固定版本授予限定链接许可。该许可不适用于其他版本或任何第三方代码。
- Rust 标准库声明见玩家包 `tools/builder/COPYRIGHT-library.html`。fxhash、MinHook、Dear ImGui 和 cimgui 的声明见 Rust 清单第 105 至 108 项。
- 发布时请将 `ERA-FFXIV-v2.4.0-Source.zip` 与玩家包放在[同一下载页](https://github.com/RINdo-prime/ERA-FFXIV/releases)，提供相应版本的项目源码、锁文件、构建和安装脚本。上游源码按本页的版本链接及 `Cargo.lock` 获取。`docs/BUILD.md` 说明如何恢复外部依赖。源码交付要求见 [GPLv3 第 6 条](https://opensource.org/license/gpl-3-0)。
