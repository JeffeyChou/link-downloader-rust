import AppKit

// Keep all installation decisions and filesystem changes in the bundled Rust CLI.
let executable = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/dl")
if CommandLine.arguments.contains("--self-test") {
    let task = Process()
    task.executableURL = executable
    task.arguments = ["gopeed", "install", "--help"]
    try task.run()
    task.waitUntilExit()
    exit(task.terminationStatus)
}
let app = NSApplication.shared
app.setActivationPolicy(.regular)
app.activate(ignoringOtherApps: true)
let chinese = Locale.preferredLanguages.first?.hasPrefix("zh") == true
func tr(_ zh: String, _ en: String) -> String { chinese ? zh : en }

func dialog(_ title: String, _ text: String, _ buttons: [String]) -> NSAlert {
    let alert = NSAlert()
    alert.messageText = title
    alert.informativeText = text
    buttons.forEach { alert.addButton(withTitle: $0) }
    return alert
}

let cancel = tr("取消", "Cancel")
let ok = tr("完成", "Done")
let title = "Link Downloader " + (Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "")
let welcome = dialog(title, tr(
    "自动补齐 Gopeed、yt-dlp 和 FFmpeg，然后打开 Gopeed 配对。升级会重启本机服务，请先完成下载并在 Gopeed 中移除旧扩展。",
    "Install missing Gopeed, yt-dlp and FFmpeg, then open Gopeed to pair. Upgrading restarts the local service. Finish downloads and remove the old extension first."
), [tr("安装或升级", "Install or upgrade"), tr("管理", "Manage"), cancel])
let startup = NSButton(checkboxWithTitle: tr("登录时启动下载服务", "Start companion at sign-in"), target: nil, action: nil)
startup.sizeToFit()
welcome.accessoryView = startup

func action() -> [String]? {
    switch welcome.runModal() {
    case .alertFirstButtonReturn:
        return ["install", "--with-deps", "--replace"] + (startup.state == .on ? ["--at-login"] : [])
    case .alertSecondButtonReturn:
        let manage = dialog(title, tr("检查并打开新版安装包，或卸载当前用户的服务。", "Check for a newer installer or uninstall the local service."),
                            [tr("获取更新", "Get update"), tr("卸载", "Uninstall"), cancel])
        switch manage.runModal() {
        case .alertFirstButtonReturn: return ["update"]
        case .alertSecondButtonReturn:
            let confirm = dialog(title, tr("请先完成下载。即将停止服务、移除自启和配对目录，保留账号、下载文件和媒体工具。",
                "Finish downloads first. This stops the service and removes startup and pairing files. Accounts, downloads and media tools are kept."),
                [cancel, tr("确认卸载", "Uninstall")])
            return confirm.runModal() == .alertSecondButtonReturn ? ["uninstall", "--stop"] : nil
        default: return nil
        }
    default: return nil
    }
}

guard let arguments = action() else { exit(0) }
let progress = dialog(title, tr("正在处理，请稍候。首次下载依赖可能需要几分钟。", "Working… Downloading missing packages can take a few minutes."), [""])
progress.buttons.first?.isHidden = true
progress.window.standardWindowButton(.closeButton)?.isEnabled = false
let spinner = NSProgressIndicator(frame: NSRect(x: 0, y: 0, width: 260, height: 16))
spinner.isIndeterminate = true
spinner.startAnimation(nil)
progress.accessoryView = spinner
let output = Pipe()
let task = Process()
task.executableURL = executable
task.arguments = ["--json", "gopeed"] + arguments
task.standardOutput = output
task.standardError = FileHandle.nullDevice
do {
    try task.run()
} catch {
    dialog(title, error.localizedDescription, [ok]).runModal()
    exit(1)
}
var response = Data()
DispatchQueue.global().async {
    let bytes = output.fileHandleForReading.readDataToEndOfFile()
    task.waitUntilExit()
    DispatchQueue.main.async {
        response = bytes
        app.stopModal()
    }
}
progress.runModal()
let body = (try? JSONSerialization.jsonObject(with: response)) as? [String:Any]
guard let data = body?["data"] as? [String:Any], task.terminationStatus == 0 else {
    let failure = body?["error"] as? [String:Any]
    dialog(tr("操作失败", "Operation failed"), failure?["message"] as? String ?? "Check the installation and retry.", [ok]).runModal()
    exit(1)
}
if let folder = data["extension_folder"] as? String {
    var message = tr("在 Gopeed 中确认 dl bridge 已启用。如果没有出现，请从配对文件夹安装。文件夹含私有令牌，请勿分享。",
                     "Confirm dl bridge in Gopeed. If missing, install from the paired folder. Keep it private.")
    if data["startup_error"] != nil { message += tr("\n自启未设置。", "\nStartup could not be enabled.") }
    if dialog(tr("服务已启动", "Companion running"), message, [ok, tr("显示文件夹", "Show folder")]).runModal() == .alertSecondButtonReturn {
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: folder)])
    }
} else if arguments.first == "update" {
    dialog(title, data["installer"] as? String ?? tr("当前已是最新版本。", "You're up to date."), [ok]).runModal()
} else {
    dialog(title, tr("服务已卸载。请在 Gopeed 中移除 dl bridge，并按需移除本应用。", "Service uninstalled. Remove dl bridge in Gopeed. You can now remove this app."), [ok]).runModal()
}
