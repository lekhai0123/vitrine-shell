//! Interface language. The English text is the key, so a missing translation shows English, never a code.
//! Only the interface's own words pass through here; names of files, folders, apps and windows never do.
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use theme::Language;
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::core::{PCWSTR, w};

static VIETNAMESE: AtomicBool = AtomicBool::new(false);

/// `Look::current` calls this whenever the settings were read.
pub fn set(l: Language) {
    let vi = match l {
        Language::English => false,
        Language::Vietnamese => true,
        // SAFETY: no arguments. 0x2A is LANG_VIETNAMESE.
        Language::Auto => unsafe { GetUserDefaultUILanguage() & 0x3FF == 0x2A },
    };
    VIETNAMESE.store(vi, Relaxed);
}

fn table() -> &'static HashMap<&'static str, &'static str> {
    static T: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    T.get_or_init(|| VI.iter().copied().collect())
}

pub fn t(s: &'static str) -> &'static str {
    if !VIETNAMESE.load(Relaxed) {
        return s;
    }
    table().get(s).copied().unwrap_or(s)
}

/// For text of ours that was stored, such as the label of a pinned Vitrine app.
pub fn own(s: &str) -> &str {
    if !VIETNAMESE.load(Relaxed) {
        return s;
    }
    table().get(s).copied().unwrap_or(s)
}

/// Fills each `{}` of the translated text in turn.
pub fn fill(s: &'static str, args: &[&dyn std::fmt::Display]) -> String {
    let mut parts = t(s).split("{}");
    let mut out = parts.next().unwrap_or_default().to_string();
    for (i, p) in parts.enumerate() {
        if let Some(a) = args.get(i) {
            out += &a.to_string();
        }
        out += p;
    }
    out
}

pub fn vietnamese() -> bool {
    VIETNAMESE.load(Relaxed)
}

/// Locale for dates: the user's own unless the interface language was chosen to be different.
pub fn locale() -> PCWSTR {
    if VIETNAMESE.load(Relaxed) { w!("vi-VN") } else { PCWSTR::null() }
}

pub fn translated(s: &str) -> bool {
    table().contains_key(s)
}

const VI: &[(&str, &str)] = &[
    // Dock
    ("Not running", "Chưa chạy"),
    ("1 window", "1 cửa sổ"),
    ("{} windows", "{} cửa sổ"),
    ("Empty Recycle Bin…", "Dọn sạch Thùng rác…"),
    ("Show in folder", "Hiện trong thư mục"),
    ("Open", "Mở"),
    ("New window", "Cửa sổ mới"),
    ("Remove from Dock", "Bỏ khỏi Dock"),
    ("Keep in Dock", "Giữ trong Dock"),
    ("Close window", "Đóng cửa sổ"),
    ("Close all windows", "Đóng mọi cửa sổ"),
    ("Start menu", "Menu Start"),
    ("Show Windows taskbar", "Hiện thanh tác vụ Windows"),
    ("Hide Windows taskbar", "Ẩn thanh tác vụ Windows"),
    ("Appearance settings…", "Cài đặt giao diện…"),
    ("Quit Dock", "Thoát Dock"),
    ("Loading…", "Đang tải…"),
    ("Empty folder", "Thư mục trống"),
    ("Open {}", "Mở {}"),
    ("Open {} ({} items)", "Mở {} ({} mục)"),
    ("Recycle Bin", "Thùng rác"),
    ("Files", "Tệp"),
    ("Search", "Tìm kiếm"),
    ("Settings", "Cài đặt"),
    ("Downloads", "Tải xuống"),
    // Menu bar
    ("Desktop", "Màn hình nền"),
    ("Windows Settings", "Cài đặt Windows"),
    ("Task Manager", "Trình quản lý tác vụ"),
    ("Lock screen", "Khóa màn hình"),
    ("Sleep", "Ngủ"),
    ("Sign out…", "Đăng xuất…"),
    ("Restart…", "Khởi động lại…"),
    ("Shut down…", "Tắt máy…"),
    ("Quit Vitrine (restore native shell only)", "Thoát Vitrine (chỉ dùng giao diện Windows)"),
    ("Sign out now? Unsaved work may be lost.", "Đăng xuất ngay? Nội dung chưa lưu có thể bị mất."),
    (
        "Restart this computer now? Unsaved work may be lost.",
        "Khởi động lại máy ngay? Nội dung chưa lưu có thể bị mất.",
    ),
    ("Shut down this computer now? Unsaved work may be lost.", "Tắt máy ngay? Nội dung chưa lưu có thể bị mất."),
    ("Network", "Mạng"),
    ("Offline", "Mất mạng"),
    ("Connected", "Đã kết nối"),
    ("Stay awake", "Giữ thức"),
    ("Screen stays on", "Màn hình luôn sáng"),
    ("Off", "Tắt"),
    ("On", "Bật"),
    ("No device", "Không có"),
    ("Muted", "Đã tắt tiếng"),
    ("Microphone", "Micro"),
    ("Auto", "Tự động"),
    ("Light", "Sáng"),
    ("Dark", "Tối"),
    ("Focus", "Tập trung"),
    ("Night light", "Đèn đêm"),
    ("Display", "Màn hình"),
    ("Brightness", "Độ sáng"),
    ("Sound", "Âm thanh"),
    ("Apps playing sound", "Ứng dụng đang phát tiếng"),
    ("Screenshot", "Chụp màn"),
    ("Overview", "Tổng quan"),
    ("Lock", "Khóa"),
    ("Memory", "Bộ nhớ"),
    ("{} of {} GB", "{} / {} GB"),
    ("Mute sound", "Tắt tiếng"),
    ("App icons (experimental)", "Icon ứng dụng (thử nghiệm)"),
    (
        "Notification icons of other programs in the bar; Windows keeps its own too",
        "Icon khay của các app hiện trên thanh; khay Windows vẫn giữ nguyên",
    ),
    ("Notification icon", "Icon thông báo"),
    ("Menu", "Menu"),
    ("Visible when sharing", "Hiện khi chia sẻ màn hình"),
    ("Visible when sharing (on for Remote Desktop)", "Hiện khi chia sẻ màn hình (đang bật vì Remote Desktop)"),
    ("Panels show up in captures", "Người xem thấy Dock và các bảng"),
    ("Live glass hides from captures", "Kính live ẩn với người xem"),
    ("On, remote session", "Bật, đang điều khiển từ xa"),
    ("Play", "Phát"),
    ("Pause", "Tạm dừng"),
    ("Next track", "Bài sau"),
    ("Previous track", "Bài trước"),
    ("Next month", "Tháng sau"),
    ("Previous month", "Tháng trước"),
    ("Disk", "Ổ đĩa"),
    ("Open Windows notifications", "Mở thông báo Windows"),
    ("Unknown artist", "Không rõ nghệ sĩ"),
    ("Control Center", "Trung tâm điều khiển"),
    ("Today", "Hôm nay"),
    // Search
    ("Searching…", "Đang tìm…"),
    ("No results", "Không có kết quả"),
    ("Enter: copy result", "Enter: chép kết quả"),
    (
        "Enter: open   Ctrl+Enter: show in folder   Alt+Enter: properties   Ctrl+C: copy path",
        "Enter: mở   Ctrl+Enter: hiện trong thư mục   Alt+Enter: thuộc tính   Ctrl+C: chép đường dẫn",
    ),
    ("Enter: open", "Enter: mở"),
    ("{} to toggle", "{} để bật/tắt"),
    ("   •   Indexing…", "   •   Đang lập chỉ mục…"),
    ("   •   Windows Search unavailable", "   •   Windows Search không dùng được"),
    // Overview, Launchpad
    ("No open windows", "Không có cửa sổ nào"),
    ("Search apps", "Tìm ứng dụng"),
    ("Press Enter to search everywhere for “{}”", "Nhấn Enter để tìm “{}” ở mọi nơi"),
    ("Frequently used", "Hay dùng"),
    ("Frequently used apps", "Ứng dụng hay dùng"),
    ("Counted on this computer only", "Chỉ đếm trên máy này"),
    ("System tools", "Công cụ hệ thống"),
    ("New group", "Nhóm mới"),
    ("{} apps", "{} ứng dụng"),
    ("Run as administrator", "Chạy với quyền quản trị"),
    ("Open file location", "Mở vị trí tệp"),
    ("Hide from Launchpad", "Ẩn khỏi Launchpad"),
    ("Uninstall in Windows Settings…", "Gỡ trong Cài đặt Windows…"),
    ("Rename", "Đổi tên"),
    ("Ungroup", "Bỏ nhóm"),
    ("Show hidden apps", "Hiện ứng dụng đã ẩn"),
    ("Reset the arrangement…", "Đặt lại cách sắp xếp…"),
    ("Sort all apps by name again and dissolve all groups?", "Xếp lại mọi ứng dụng theo tên và bỏ hết nhóm?"),
    ("No apps found", "Không thấy ứng dụng nào"),
    // Explorer
    ("Split view is off. F3 opens it.", "Chưa chia đôi. Nhấn F3 để bật."),
    ("Both panes show the same folder.", "Hai khung đang ở cùng một thư mục."),
    ("{} item(s) could not be processed", "{} mục không xử lý được"),
    ("Undone", "Đã hoàn tác"),
    (
        "The item was changed or removed meanwhile; nothing was renamed.",
        "Mục đã bị thay đổi hoặc xóa trong lúc đó; không đổi tên gì cả.",
    ),
    ("Stopped after {} item(s)", "Đã dừng sau {} mục"),
    ("{} file(s) replaced; this cannot be undone", "Đã thay {} tệp; thao tác này không hoàn tác được"),
    (
        "{} item(s) changed since; undo skipped to protect them",
        "{} mục đã thay đổi sau đó; bỏ qua hoàn tác để không làm hỏng chúng",
    ),
    (
        "{} chosen item(s) changed since the comparison. Close and compare again.",
        "{} mục đã chọn thay đổi sau khi so sánh. Đóng lại và so sánh lần nữa.",
    ),
    (
        "By name, size and time of change; contents are not read.",
        "So theo tên, kích thước và thời gian sửa; không đọc nội dung.",
    ),
    ("Nothing to undo", "Không có gì để hoàn tác"),
    ("No closed tab", "Không có thẻ nào vừa đóng"),
    ("Enter a full path.", "Hãy nhập đường dẫn đầy đủ."),
    ("A file operation is still running.", "Một thao tác tệp vẫn đang chạy."),
    ("A folder can't be moved or copied into itself.", "Không thể chuyển hay chép thư mục vào chính nó."),
    (
        "A new name is still used by another selected item. Try another pattern.",
        "Tên mới vẫn trùng với một mục đang chọn. Hãy thử mẫu khác.",
    ),
    ("“{}” already exists here", "“{}” đã có ở đây"),
    ("“{}” would be used twice", "“{}” sẽ bị dùng hai lần"),
    ("The name is empty.", "Tên đang trống."),
    ("This name is reserved by Windows.", "Windows không cho dùng tên này."),
    ("The name is too long.", "Tên quá dài."),
    ("New folder", "Thư mục mới"),
    ("None", "Không"),
    ("Tag", "Thẻ màu"),
    ("Quick Look\tSpace", "Xem nhanh\tSpace"),
    ("Open in new tab", "Mở trong thẻ mới"),
    ("Open in other pane", "Mở ở khung kia"),
    ("Copy to other pane\tF7", "Chép sang khung kia\tF7"),
    ("Move to other pane\tF8", "Chuyển sang khung kia\tF8"),
    ("Compare panes…\tF9", "So sánh hai khung…\tF9"),
    ("Rename items…\tF2", "Đổi tên các mục…\tF2"),
    ("Copy path\tCtrl+Shift+C", "Chép đường dẫn\tCtrl+Shift+C"),
    ("Open terminal here\tF4", "Mở terminal ở đây\tF4"),
    ("Favorites", "Yêu thích"),
    ("Locations", "Vị trí"),
    ("Tags", "Thẻ màu"),
    ("Recent", "Gần đây"),
    ("Documents", "Tài liệu"),
    ("Pictures", "Ảnh"),
    ("Music", "Nhạc"),
    ("Videos", "Video"),
    ("Home", "Thư mục chính"),
    ("Local Disk", "Ổ đĩa"),
    ("Red", "Đỏ"),
    ("Orange", "Cam"),
    ("Yellow", "Vàng"),
    ("Green", "Xanh lá"),
    ("Blue", "Xanh dương"),
    ("Purple", "Tím"),
    ("Grey", "Xám"),
    ("Link", "Liên kết"),
    ("Folder", "Thư mục"),
    ("File", "Tệp"),
    ("New name   # number   * old name   old=>new replaces", "Tên mới   # số   * tên cũ   cũ=>mới thay chữ"),
    ("Filter", "Lọc"),
    ("Search everywhere", "Tìm khắp máy"),
    ("Search everywhere needs Vitrine Search running.", "Tìm khắp máy cần Vitrine Search đang chạy."),
    ("Results for “{}”", "Kết quả cho “{}”"),
    ("{} results", "{} kết quả"),
    ("Name", "Tên"),
    ("Date Modified", "Ngày sửa"),
    ("Kind", "Loại"),
    ("Size", "Kích thước"),
    ("Modified", "Sửa lúc"),
    ("No matching items", "Không có mục nào khớp"),
    ("This folder is empty", "Thư mục này trống"),
    ("Drives", "Ổ đĩa"),
    ("Folders", "Thư mục"),
    ("{} free of {}", "Còn {} / {}"),
    ("Network drive", "Ổ mạng"),
    ("Not ready", "Chưa sẵn sàng"),
    ("{} drives, {} free", "{} ổ đĩa, còn {}"),
    ("1 item", "1 mục"),
    ("{} items", "{} mục"),
    ("{} of {} selected, {}", "Chọn {} trong {}, {}"),
    ("  •  {} free", "  •  còn {}"),
    ("  •  Loading…", "  •  Đang tải…"),
    ("  •  Working…", "  •  Đang xử lý…"),
    ("Counting…", "Đang đếm…"),
    // Settings
    ("Results", "Kết quả"),
    ("No settings found", "Không thấy mục nào"),
    ("Live glass", "Kính live"),
    ("Aa  Panel text", "Aa  Chữ trên nền"),
    ("approximate", "gần đúng"),
    ("Fixed", "Cố định"),
    ("on", "bật"),
    ("off", "tắt"),
    ("Set every Vitrine setting back to its default?", "Đưa mọi cài đặt Vitrine về mặc định?"),
    ("Appearance", "Giao diện"),
    ("Theme", "Chủ đề"),
    ("Auto follows Windows", "Tự động theo Windows"),
    ("Language", "Ngôn ngữ"),
    ("Auto follows the Windows display language", "Tự động theo ngôn ngữ hiển thị của Windows"),
    ("Accent color", "Màu nhấn"),
    ("Corner radius", "Độ bo góc"),
    ("Material", "Chất liệu"),
    ("Fixed look", "Giao diện cố định"),
    (
        "Same everywhere. Off: live glass, in Win+Shift+S screenshots only",
        "Giống nhau mọi nơi. Tắt: kính live, chỉ hiện khi chụp Win+Shift+S",
    ),
    ("Clarity", "Độ trong"),
    ("Higher lets more show through", "Càng cao càng thấy rõ phía sau"),
    ("Text readability", "Độ dễ đọc"),
    ("Extra body behind text", "Nền đậm hơn sau chữ"),
    ("Adapt to background", "Đổi theo nền"),
    ("Panels switch between light and dark with what is behind them", "Bảng tự chuyển sáng/tối theo nội dung phía sau"),
    ("Live glass effects", "Hiệu ứng kính live"),
    ("Quality", "Chất lượng"),
    ("Off is opaque and uses the least power", "Tắt là nền đặc, ít tốn điện nhất"),
    ("Balanced", "Cân bằng"),
    ("Ultra", "Cao nhất"),
    ("Blur", "Làm mờ"),
    ("Refraction", "Khúc xạ"),
    ("Bending at the edges", "Bẻ cong ở mép"),
    ("Dispersion", "Tán sắc"),
    ("Colour fringes", "Viền màu"),
    ("Highlights", "Ánh sáng"),
    ("Light along the rim", "Sáng dọc theo viền"),
    ("Quality is off", "Chất lượng đang tắt"),
    ("Only with Fixed look off", "Chỉ khi tắt Giao diện cố định"),
    ("Only with Auto appearance", "Chỉ khi giao diện Tự động"),
    ("Only with Quality or Ultra", "Chỉ với Chất lượng hoặc Cao nhất"),
    ("Position", "Vị trí"),
    ("Screen edge", "Cạnh màn hình"),
    ("Bottom", "Dưới"),
    ("Left", "Trái"),
    ("Right", "Phải"),
    ("Auto-hide", "Tự ẩn"),
    ("Touch the screen edge to bring it back", "Chạm mép màn hình để hiện lại"),
    ("Never", "Không"),
    ("When covered", "Khi bị che"),
    ("Always", "Luôn luôn"),
    ("Reserve screen space", "Giữ chỗ màn hình"),
    ("Maximized windows stop above the Dock", "Cửa sổ phóng to dừng trên Dock"),
    ("Maximized windows stop below the bar", "Cửa sổ phóng to dừng dưới thanh"),
    ("Only when it never hides", "Chỉ khi Dock không tự ẩn"),
    ("Icons", "Biểu tượng"),
    ("Magnification", "Phóng to"),
    ("Growth of the icon under the pointer", "Mức phóng to dưới con trỏ"),
    ("Bounce while opening", "Nảy khi đang mở"),
    ("Contents", "Nội dung"),
    ("Running apps", "Ứng dụng đang chạy"),
    ("Show apps that are open but not pinned", "Hiện ứng dụng đang mở nhưng chưa ghim"),
    ("Windows taskbar", "Thanh tác vụ Windows"),
    ("Hide the taskbar", "Ẩn thanh tác vụ"),
    ("The system tray is out of reach while it is hidden", "Khi ẩn sẽ không truy cập được khay hệ thống"),
    ("Menu Bar", "Thanh menu"),
    ("Seconds in the clock", "Hiện giây"),
    ("CPU and memory in the bar", "CPU và bộ nhớ trên thanh"),
    ("Updated every two seconds", "Cập nhật mỗi hai giây"),
    ("CPU, memory and disk in Today", "CPU, bộ nhớ và ổ đĩa trong Hôm nay"),
    ("The panel under the clock", "Bảng dưới đồng hồ"),
    ("Hot Corners", "Góc nóng"),
    ("Rest the pointer in a corner of the screen", "Để con trỏ ở góc màn hình"),
    ("Top left", "Trên trái"),
    ("Top right", "Trên phải"),
    ("Bottom left", "Dưới trái"),
    ("Bottom right", "Dưới phải"),
    ("All windows", "Mọi cửa sổ"),
    ("Windows of this app", "Cửa sổ của ứng dụng này"),
    ("Show desktop", "Hiện màn hình nền"),
    ("Shortcuts", "Phím tắt"),
    ("Anywhere", "Ở mọi nơi"),
    ("Window shortcuts", "Phím tắt cửa sổ"),
    ("Updates", "Cập nhật"),
    ("Check for updates daily", "Kiểm tra cập nhật mỗi ngày"),
    (
        "Asks GitHub for the newest version; nothing about you is sent",
        "Hỏi GitHub phiên bản mới nhất; không gửi gì về bạn",
    ),
    ("Check now", "Kiểm tra ngay"),
    ("Check", "Kiểm tra"),
    ("Vitrine {} is available", "Đã có Vitrine {}"),
    (
        "You have {}. Update now? Vitrine restarts by itself.",
        "Bạn đang dùng {}. Cập nhật ngay? Vitrine sẽ tự khởi động lại.",
    ),
    ("You have {}. Open the release page?", "Bạn đang dùng {}. Mở trang phát hành?"),
    ("Update", "Cập nhật"),
    ("Later", "Để sau"),
    ("Update failed", "Cập nhật không thành công"),
    ("Open the page", "Mở trang"),
    ("Vitrine is up to date", "Vitrine đã là bản mới nhất"),
    ("You have the newest version, {}.", "Bạn đang dùng bản mới nhất, {}."),
    ("OK", "OK"),
    ("Could not check for updates", "Không kiểm tra được cập nhật"),
    ("Check for updates?", "Kiểm tra cập nhật?"),
    (
        "Once a day Vitrine can ask GitHub for the newest version. Nothing about you is sent.",
        "Mỗi ngày một lần, Vitrine có thể hỏi GitHub phiên bản mới nhất. Không gửi gì về bạn.",
    ),
    ("Check daily", "Kiểm tra mỗi ngày"),
    ("No", "Không"),
    ("Windows key opens Launchpad", "Phím Windows mở Launchpad"),
    ("Instead of the Start menu; Ctrl+Esc still opens Start", "Thay cho menu Start; Ctrl+Esc vẫn mở Start"),
    ("Wheel step", "Bước lăn chuột"),
    ("Windows key", "Phím Windows"),
    ("How much one notch turns volume or brightness", "Mỗi nấc lăn chỉnh âm lượng hoặc độ sáng bao nhiêu"),
    ("Work while the Dock is running", "Hoạt động khi Dock đang chạy"),
    ("Set in search.json", "Đặt trong search.json"),
    ("Emergency: quit Vitrine", "Khẩn cấp: thoát Vitrine"),
    ("Quick Look", "Xem nhanh"),
    ("Split view / compare panes", "Chia đôi / so sánh hai khung"),
    ("Copy / move to the other pane", "Chép / chuyển sang khung kia"),
    ("Rename one or many", "Đổi tên một hoặc nhiều mục"),
    ("Color tag", "Thẻ màu"),
    ("General", "Chung"),
    ("Startup", "Khởi động"),
    ("Start with Windows", "Chạy cùng Windows"),
    ("Starts right after sign-in", "Mở ngay sau khi đăng nhập"),
    ("Menu bar, Dock and Search", "Thanh menu, Dock và Tìm kiếm"),
    ("Start", "Chạy"),
    ("Stop everything", "Dừng tất cả"),
    ("Windows returns to its own taskbar", "Windows dùng lại thanh tác vụ gốc"),
    ("Quit", "Thoát"),
    ("Energy", "Năng lượng"),
    ("Save battery", "Tiết kiệm pin"),
    ("Simpler live glass while unplugged", "Kính live đơn giản hơn khi rút sạc"),
    ("Recovery", "Khôi phục"),
    ("If it ever stays hidden", "Nếu lỡ bị ẩn luôn"),
    ("Bring Back", "Hiện lại"),
    ("Settings and log files", "Tệp cài đặt và nhật ký"),
    ("Open Folder", "Mở thư mục"),
    ("All settings", "Mọi cài đặt"),
    ("Back to the defaults", "Trở về mặc định"),
    ("Reset…", "Đặt lại…"),
    ("About", "Giới thiệu"),
    ("Version", "Phiên bản"),
    // Folder comparison
    ("Compare", "So sánh"),
    ("Compare needs two folders side by side (F3).", "Cần hai thư mục cạnh nhau để so sánh (F3)."),
    ("Comparing…", "Đang so sánh…"),
    ("Only on the left", "Chỉ có bên trái"),
    ("Only on the right", "Chỉ có bên phải"),
    ("Newer on the left", "Bên trái mới hơn"),
    ("Newer on the right", "Bên phải mới hơn"),
    ("Different", "Khác nhau"),
    ("Not readable", "Không đọc được"),
    ("Same on both sides: {}", "Giống nhau: {}"),
    ("Both folders are the same.", "Hai thư mục giống nhau."),
    ("Copy left to right", "Chép trái sang phải"),
    ("Copy right to left", "Chép phải sang trái"),
    ("Skip", "Bỏ qua"),
    ("{} to copy, {}", "{} mục sẽ chép, {}"),
    ("Update the right", "Cập nhật bên phải"),
    ("Update the left", "Cập nhật bên trái"),
    ("Update both", "Cập nhật cả hai"),
    ("Copy", "Chép"),
    ("Close", "Đóng"),
    ("Cancel", "Hủy"),
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table_is_consistent() {
        assert_eq!(table().len(), VI.len(), "duplicate key");
        for (e, v) in VI {
            assert_eq!(e.matches("{}").count(), v.matches("{}").count(), "{e}");
            assert_eq!(e.matches('\t').count(), v.matches('\t').count(), "{e}");
            assert!(!v.is_empty());
        }
    }
    #[test]
    fn fills_in_order() {
        assert_eq!(fill("{} free of {}", &[&"1 GB", &"2 GB"]), "1 GB free of 2 GB");
        assert_eq!(fill("“{}” already exists here", &[&"a{}b"]), "“a{}b” already exists here");
        assert_eq!(own("holiday.jpg"), "holiday.jpg");
    }
}
