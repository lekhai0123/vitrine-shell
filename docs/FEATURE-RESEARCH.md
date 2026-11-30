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

## Explorer, khảo sát lần hai (30/11/2026)

Nguồn đọc được: [GeeksChalk về macOS 27](https://geekschalk.com/liquid-glass-macos/),
[Macworld về macOS 27](https://www.macworld.com/article/3139330/macos-27-mac-features-siri-apple-intelligence-release-date-compatibility.html),
[Apple HIG: Sidebars](https://developer.apple.com/design/human-interface-guidelines/sidebars.md),
[Files: dual pane](https://files.community/docs/features/dual-pane), [Files: sidebar](https://files.community/docs/features/sidebar),
[ForkLift](https://binarynights.com/), [Dolphin](https://userbase.kde.org/Dolphin/File_Management),
[Eclectic Light: thư mục trong Tahoe](https://eclecticlight.co/2025/09/18/customising-folders-in-tahoe/).
AppleInsider trả 403; trang Windows Central bị cắt trước phần nội dung. Không nguồn nào cho số đo bán kính góc.

| Điều học được | Nguồn | Trong Vitrine |
|---|---|---|
| Sidebar ra sát mép cửa sổ, tách rõ khỏi nội dung | macOS 27 | Có |
| Icon sidebar có màu; xám đi khi cửa sổ không ở trước | macOS 27 | Có |
| Mọi góc cửa sổ cùng độ bo | macOS 27 | 12 px |
| Nút ẩn/hiện sidebar; tối đa hai cấp, có tiêu đề nhóm gập được | HIG | Có, thêm kéo đổi độ rộng |
| Trang Home có widget ổ đĩa, thư mục, gần đây | Files | Trang Overview |
| F3 chia đôi, mỗi khung có đường dẫn riêng, nút đóng khung | Dolphin | Có |
| Mở thư mục ở khung kia; thả vào sidebar để chuyển/chép | Files | Có |
| Thư mục hệ thống có biểu tượng riêng | Finder | Hình vẽ riêng, mỗi loại một màu và ký hiệu |
| So sánh/đồng bộ thư mục | ForkLift | Có (F9) |
| Duyệt đồng bộ hai khung, chia ngang | ForkLift, Files | Chưa |

Bo góc trên Windows 10: DWM không hỗ trợ (chỉ từ bản 22000). Cửa sổ Explorer là toàn vùng client, tự vẽ góc, viền và bóng bằng
alpha từng pixel, giữ nguyên viền kéo giãn vô hình 8 px nên Snap và phóng to vẫn như thường.

## Settings, khảo sát (30/11/2026)

Nguồn đọc được: Apple HIG [Settings](https://developer.apple.com/design/human-interface-guidelines/settings.md),
[Toggles](https://developer.apple.com/design/human-interface-guidelines/toggles.md), [Sliders](https://developer.apple.com/design/human-interface-guidelines/sliders.md);
[Microsoft: app settings](https://learn.microsoft.com/en-us/windows/apps/design/app-settings/guidelines-for-app-settings);
[GNOME: boxed lists](https://developer.gnome.org/hig/patterns/containers/boxed-lists.html);
[9to5Mac về thanh trượt Liquid Glass](https://9to5mac.com/2026/09/22/macos-27-gives-you-more-control-over-liquid-glass/).
Không nguồn nào nói về ô tìm kiếm trong cài đặt hay nút đặt lại.

| Quy tắc | Nguồn | Áp dụng |
|---|---|---|
| Nhớ trang vừa xem, tiêu đề cửa sổ theo trang | Apple | Có |
| Một cột, có giới hạn độ rộng, nhóm khoảng 5 mục, có tiêu đề | Microsoft | 620 px; test ép tối đa 5 mục mỗi nhóm |
| Nhãn và mô tả trái, điều khiển phải; bấm cả dòng để bật tắt | Microsoft, GNOME | Có |
| Trên 5 lựa chọn thì dùng menu thả | Apple | Trên 4 (thanh phân đoạn hết chỗ); có test |
| Mục không có tác dụng vẫn hiện, mờ đi, kèm lý do | Microsoft | Có; có test |
| Bật/tắt không chỉ phân biệt bằng màu | Apple | Dấu tích trong công tắc |
| Xem trước trực tiếp vật liệu kính | macOS 27 | Có; kiểu live chỉ gần đúng |
| Áp dụng ngay, không cần xác nhận | Microsoft | Có, trừ đặt lại tất cả |
