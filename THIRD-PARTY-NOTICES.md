# 代码许可和第三方依赖

Copyright © 2026 RINdo-prime

本项目自有代码采用 **GNU General Public License version 3 only**（`GPL-3.0-only`），见 [LICENSE](LICENSE)。本声明不改变第三方组件的许可，也不授予游戏内容的使用或再分发权。

## 源码与版本

- [ERA-FFXIV](https://github.com/RINdo-prime/ERA-FFXIV) 的构建步骤见 [BUILD.md](docs/BUILD.md)。各 Rust 组件依赖由 `Cargo.lock` 锁定，Windows 构建输入见 `profiles/build-inputs.sha256.txt`。
- [ME3 0.13.0](https://github.com/garyttierney/me3/tree/v0.13.0) 负责离线加载。Windows 包内的 `tools/me3` 保留上游 MIT 和 Apache-2.0 文本。
- [Smithbox 2.2.6](https://github.com/vawser/Smithbox/tree/d144cc7f85b755665f3291edf1bae847094c1963) 提供 [Andre 与 SoulsFormats](https://github.com/vawser/Smithbox/tree/d144cc7f85b755665f3291edf1bae847094c1963/src/Andre) 及 [HKLib 相关组件](https://github.com/vawser/Smithbox/tree/d144cc7f85b755665f3291edf1bae847094c1963/src/Havok)。合成器在同一进程引用 Andre.SoulsFormats，保留其 GPLv3 文本。Smithbox 和 HKLib 各自的 MIT 声明见[构建器的第三方说明](tools/builder/THIRD-PARTY-NOTICES.txt)。
- 上述说明也记录了 .NET Runtime 10.0.14、ASP.NET Core 10.0.12 的部分组件、DotNext、ZstdNet 及其 Windows x64 原生库、BouncyCastle、CommunityToolkit 和 System.IO.Hashing。导入的上游文件按字节比对。未直接随源码提供第三方 DLL。
- [Rust 依赖清单和许可文本](tools/builder/RUST-NOTICES.txt) 包括 [Ironworks](https://github.com/ackwell/ironworks/tree/49bdf0384c7b4390f590e06a80874aee2d7a3bfd)、[hudhook](https://github.com/veeenu/hudhook) 等直接和传递依赖，也列出测试及构建依赖。该清单不表示其中每个包都会链接进最终程序。

## 二进制发布前仍需核对

1. [fromsoftware-rs 的 Cargo 声明](https://github.com/vswarte/fromsoftware-rs/blob/57023153d786c4b13fe95d9170e6dcd9d35093ea/Cargo.toml) 与仓库附带的 [MIT NON-AI](https://github.com/vswarte/fromsoftware-rs/blob/57023153d786c4b13fe95d9170e6dcd9d35093ea/LICENSE-MIT-NON-AI) 和 [ASL2 NON-AI](https://github.com/vswarte/fromsoftware-rs/blob/57023153d786c4b13fe95d9170e6dcd9d35093ea/LICENSE-ASL2-NON-AI) 文本存在差异。需澄清适用条款与组合分发条件。
2. 核实 Smithbox 中 UXM 文件名字典、Havok 类型注册表的再分发范围，以及 [bhd5-decrypt-rust](https://github.com/vawser/Smithbox/tree/d144cc7f85b755665f3291edf1bae847094c1963/src/Andre/Andre.Formats/native/bhd5-decrypt-rust) 的源码、构建对应关系和适用通知。核对 Rust 标准库、原生依赖和 fxhash 等剩余许可项。
3. 依照 [GPLv3 第 6 条](https://opensource.org/license/gpl-3-0) 为覆盖的最终程序提供匹配的完整对应源码、依赖、修改和可执行的构建说明。下载页应明确给出获取方式。仅有哈希或上游链接不能证明这些工作已经完成。
