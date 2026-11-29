# Nghiên cứu tính năng (30/11/2026)

Nguồn đã đọc: Apple Mac User Guide ([Desktop & Dock](https://support.apple.com/guide/mac-help/mchlp1119),
[Control Center](https://support.apple.com/guide/mac-help/mchl50f94f8f/mac),
[Notification Center](https://support.apple.com/guide/mac-help/mchl2fb1258f/mac),
[thư mục trong Dock](https://support.apple.com/guide/mac-help/use-folders-in-the-dock-mchl231f08fb/mac),
[Finder](https://support.apple.com/guide/mac-help/mchlp2605/mac), [Quick Look](https://support.apple.com/guide/mac-help/mh14119/mac)),
[GNOME 48](https://release.gnome.org/48/), [GNOME 49](https://release.gnome.org/49/),
[Dash to Dock qua It's FOSS](https://itsfoss.com/dash-to-dock-tips/) (trang chính của dự án trả 404),
[MyDockFinder](https://store.steampowered.com/app/1787090/MyDockFinder/?l=english), [Seelen UI](https://github.com/eythaann/Seelen-UI),
[YASB](https://github.com/amnweb/yasb), [Files](https://files.community/). Chỉ lấy ý tưởng tính năng, không lấy mã hay tài nguyên.

## Đã thêm

| Tính năng | Có ở | Ghi chú |
|---|---|---|
| Ẩn taskbar, Dock giữ chỗ màn hình | Seelen UI, MyDockFinder | API AppBar công khai, có tiến trình canh |
| Control Center | macOS, GNOME, YASB | Mạng, giữ thức, micro, âm lượng từng app, media |
| Lịch + widget hệ thống | macOS, GNOME | Today |
| Stack thư mục, Thùng rác, thả file, kéo ra để bỏ | macOS, Dash to Dock | |
| Cuộn chuột đổi cửa sổ | Dash to Dock | |
| Overview, cửa sổ của app | Mission Control, GNOME | Thumbnail DWM |
| Launchpad | macOS, GNOME, YASB | |
| Góc nóng | macOS, GNOME | Không hook chuột, không polling |
| Quick Look, cỡ thư mục | Finder, Files | |
| Thẻ màu | Finder, Files | Lưu ngoài file |
| Đổi tên hàng loạt | Finder, Nautilus | Xem trước, hoàn tác |
| Mở lại tab, chép đường dẫn, mở terminal, chọn bằng khung | Files, Nautilus | |

## Không thêm, và lý do

| Tính năng | Lý do |
|---|---|
| Danh sách thông báo Windows | `UserNotificationListener` cần app đóng gói có quyền; chỉ mở Action Center gốc |
| Khay hệ thống thay thế | Không có API công khai để đọc icon khay |
| Badge, thanh tiến độ trên icon | `ITaskbarList` chỉ gửi tới taskbar gốc |
| Bật/tắt Focus, Night Light trực tiếp | Không có API công khai; mở đúng trang Windows Settings |
| Đổi thiết bị ra âm thanh | `IPolicyConfig` không được ghi tài liệu |
| Độ sáng màn hình rời (DDC/CI) | Ghi vào màn hình; trang MyDockFinder cũng cảnh báo rủi ro |
| Hiệu ứng genie khi thu nhỏ | Cần can thiệp DWM |
| Chia/tiling cửa sổ, desktop ảo có animation | Windows đã có Snap; API desktop ảo công khai quá hạn chế |
| Thời tiết, AirDrop, đồng bộ điện thoại | Gọi mạng, hoặc phụ thuộc hệ sinh thái Apple |
| Git, nén/giải nén, hai khung trong Explorer | Để dành; menu chuột phải gốc đã có nén |
