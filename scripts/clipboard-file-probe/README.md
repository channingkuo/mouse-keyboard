# M4 文件剪贴板原型

这两个程序用于验证[文件复制设计](../../docs/superpowers/specs/2026-12-18-m4-file-copy-design.md)第 8 节的原生粘贴路径。两端使用本地测试数据。单独运行原型即可观察系统调用顺序，跨设备传输由后续的 v3 实现接入。

## macOS Finder

在仓库根目录执行。

```bash
mkdir -p target
xcrun swiftc -target "$(uname -m)-apple-macosx12.0" \
  -module-cache-path target/release/swift-cache -warnings-as-errors \
  scripts/clipboard-file-probe/finder.swift -o target/mk-finder-probe
target/mk-finder-probe --self-test
```

自检使用独立剪贴板和临时目标目录。它先模拟只创建一个占位，确认输出 `paste-incomplete`，再在两个目录分别创建完整的一组占位，确认各出现一次 `paste-observed`。自检要求工作目录位于当前用户主目录内。

真实 Finder 验证使用系统剪贴板，会替换原内容。先在 Finder 打开主目录下两个空测试文件夹，再运行 `target/mk-finder-probe 1`。在第一个目录用 ⌘V，第二个目录用「编辑 → 粘贴」。预期两个目录各有一个 UUID 占位，日志为两个独立批次。退出后用 `target/mk-finder-probe 2` 重复，记录两个占位是否在 2 秒内同时被识别。还可分别在 Downloads、桌面和主目录外的空测试目录检查权限和可观测范围。

- `published` 表示已注册延迟提供器。每条 `provided` 对应一个首次请求的文件 URL，放置目标占位前正文计数为零。
- `matched` 表示观察到已核对身份的目标占位。只读取 URL 而未创建目标占位时，30 秒后应出现 `observe-timeout`。
- Ctrl+C 撤销仍由原型持有的剪贴板，并清理私有源目录。Finder 创建的目标零字节文件保留下来供检查，测试结束后可清理专用测试文件夹。

## Windows 文件资源管理器

在 Windows 的 Visual Studio Developer Command Prompt 中，从仓库根目录执行。

```bat
if not exist target mkdir target
cl /nologo /EHsc /W4 /std:c++17 /Fo:target\mk-explorer-probe.obj /Fe:target\mk-explorer-probe.exe scripts\clipboard-file-probe\explorer.cpp /link ole32.lib shell32.lib uuid.lib user32.lib
target\mk-explorer-probe.exe --self-test
target\mk-explorer-probe.exe
```

自检直接调用 COM 对象，覆盖只读清单、共享批次、空文件、跳转与按范围读取、撤销、释放后新建批次。正常模式会替换系统剪贴板，发布一个 32 MiB 文件和一个空文件。在资源管理器的空测试文件夹粘贴，核对长度和 SHA-256。32 MiB 文件的第 `i` 个字节为 `i % 251`，预期哈希为 `1cbd22e11bc209926b1e050d644779ba4105d7a023109c3b78bb35edf5c7c292`。空文件大小为 0 字节。

- `describe`、`stream-open` 和 `stat` 只记录清单、打开流和大小查询。第一条 `read` 标记正文读取的开始。记录同一批次的流打开、跳转、释放和批次结束顺序。
- 用 `--slow` 延迟每次读取，便于在复制窗口中取消，或在第一个粘贴尚未完成时尝试第二个目录。首批全部流释放后再粘贴一次，核对批次 ID 递增。
- 用 `--fail-read` 让首次提供正文后的下一次正文读取返回错误，观察资源管理器的提示和目的地处理。Ctrl+C 可撤销当前剪贴板；在其他应用中复制新内容也会导致原型退出。


## #14 系统进度与取消

在 Windows 资源管理器对同一个空目标目录分别运行 `--slow`、`--progress-flag`
和 `--native`。三个模式都限速，后两个模式依次加入描述符的 `FD_PROGRESSUI`
和 `IDataObjectAsyncCapability`。每次用 Ctrl+V 或「粘贴」启动，然后在系统窗口停止复制。
`query-async`、`operation-start`、`operation-end`、`read` 和 `stream-release`
可用于确认资源管理器何时进入异步模式，以及停止时是否回报失败并释放文件流。
取消后把同一个剪贴板条目重新粘贴到空目录，确认新批次和正文校验值。

### macOS File Provider 原型

原型使用独立的 File Provider 域，以约 40 秒提供一个 128 MiB 的合成文件。
在仓库根目录构建后，从 Launch Services 启动宿主，使系统识别其嵌入的扩展。

```bash
probe_dir="$(mktemp -d /private/tmp/mk-clipboard-provider.XXXXXX)"
bash scripts/clipboard-file-probe/file-provider/build.sh "$probe_dir"
app="$probe_dir/ClipboardProviderProbe.app"
host="$app/Contents/MacOS/ClipboardProviderProbe"
open -n -W "$app" --args add
"$host" add
```

1. 在 Finder 侧边栏打开 `ClipboardProviderProbe`，如有提示，点击 **Enable**。
   确认 `Probe-128MiB.bin` 标记为未下载。
2. 打开一个空的本地目标目录。运行 `"$host" copy` 将该文件 URL 放入系统剪贴板。
   用 Finder 的 ⌘V 或「编辑 → 粘贴」开始复制。
3. 在 Finder 的 Copy 窗口点击停止，检查目标目录及扩展日志。取消若传到了下载任务，
   日志会出现 `Cancellation requested by File Provider`，并以取消错误结束，而非
   `Fetch completed`。
4. 试验结束后运行 `"$host" remove` 移除测试域。要再测一次未下载文件，可重新添加域。

```bash
log show --last 10m --style compact \
  --predicate 'subsystem == "io.github.channingkuo.mk-file-provider-probe"'
```

macOS 27.0.1 上分别从 Finder 复制和由应用写入 URL，再对未下载文件执行 ⌘V。
两次都出现 Finder 的 “Copy” 窗口，窗口在传输期间显示 “Preparing to copy”、
不定进度指示器及停止按钮。点击停止后，窗口关闭且目标目录为空。两次扩展都在约 40 秒后
记录了 `Fetch completed`，期间未收到取消回调。再次粘贴成功，目标文件长度为
134217728 字节，SHA-256 为 `24f591a55b2859adf6963d9a6e8acfde4bb345ea4cb65c2f66cfe25bfad9b056`。
