# mouse-keyboard 项目约定

- 默认中文沟通；源码注释与 Rust 文档注释使用英文。
- 先读 docs/requirements/001-精简版键鼠共享.md 和已批准设计；按 M0–M5 逐步推进，不一次性导入整个上游。
- 当前阶段和遗留事项见 .Codex/docs/progress.md；阶段完成后记录 checkpoint 与决策原因。
- origin 是独立 mouse-keyboard 仓库。不得向 XxMinor/mykvm 推送，不继承其 bate 分支或自动发布规则。
- 上游代码迁入前记录路径、固定提交、修改理由和许可证；不迁移原应用标识、证书、更新公钥或用户数据。
- core 不依赖 egui、Tauri 或平台实现；platform 实现 core 定义的边界，app 负责组装。
- 首版只使用局域网，不增加无线/USB 硬件和其他通信后端。
- 新行为先定义验收与必要测试；提交前运行 README 的四项检查。双平台行为必须区分 CI 编译与实机验证。
- Conventional Commits。每次提交都提高根 Cargo.toml 的 workspace 版本，并同步 Cargo.lock。main 推送通过三平台安装包检查后按版本发布新 GitHub Release。
- Node 工具若后续确有必要，默认 pnpm；当前项目不需要 Node。
