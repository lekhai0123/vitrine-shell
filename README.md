# Vitrine

Bộ giao diện Windows native bằng Rust, lấy cảm hứng từ macOS, chạy song song với shell gốc.
Không thay thế shell, không sửa Registry, không cần quyền Administrator.

## Trạng thái

| Phần | Trạng thái |
|---|---|
| Compatibility Inspector | Xong |
| Benchmark Harness | Chạy được: `inspect`, `generate-dataset`, `baseline`, `explorer`, `search`, `dock`, `idle`, `glass`, `custom-search`, `custom-explorer`, `custom-dock`, `report`, `clean`. Chưa có: `stress`, `compare`, `all` |
| Native baseline | Hợp lệ (2026-11-29, CPU nền 7–8%). Suite `glass` cũng đã đo lại |
| Glass engine + demo | Chạy được với DDA, Wallpaper, Flat |
| Search, Explorer, Dock, Menu Bar, Settings | Chạy được, xem giới hạn bên dưới |
| Supervisor (`vitrine.exe`) | Khởi động, tự khởi động lại khi crash, safe mode, phím khẩn cấp |
| Stress/soak test, đóng gói, regression tự động | Chưa làm |

## Build

Toolchain nằm trong `.toolchain/` (không vào git): bản standalone Rust 1.100.1 MSVC. Cần MSVC Build Tools 2022 và Windows SDK.

```powershell
. .\scripts\env.ps1
cargo build --release
cargo test --release --workspace
```

## Chạy

```powershell
.\target\release\vitrine.exe            # menu bar + dock + search
.\target\release\vitrine.exe --quit     # tắt tất cả, trả lại màn hình
.\target\release\vitrine.exe --safe     # không kính, không capture
```

**Ctrl+Alt+Shift+Q**: phím khẩn cấp, tắt toàn bộ Vitrine. Taskbar và Explorer gốc luôn còn nguyên.
Component crash 3 lần trong một phút thì chuyển sang safe mode, thêm 3 lần nữa thì dừng. Nhật ký: `%LOCALAPPDATA%\Vitrine\vitrine.log`.
Không có gì tự chạy cùng Windows.

### Tùy chỉnh giao diện

`settings.exe` (hoặc menu ở góc trái Menu Bar, chuột phải trên Dock): độ trong, blur, khúc xạ, tán sắc, ánh sáng, độ dễ đọc,
bo góc, chất lượng, sáng/tối, màu nhấn, kích thước/phóng to/vị trí/ẩn của Dock, Menu Bar. Áp dụng ngay cho mọi app đang chạy.
"Reset to defaults" để về mặc định. File: `%LOCALAPPDATA%\Vitrine\appearance.json`.

### Dock

Bấm để mở, chuyển hoặc thu nhỏ; bấm lại để xoay vòng cửa sổ; Shift+bấm hoặc chuột giữa mở cửa sổ mới; giữ chuột để xem trước;
kéo để sắp xếp; chuột phải để ghim. Lần đầu chạy, Dock đọc danh sách đã ghim trên taskbar (chỉ đọc).

```powershell
.\target\release\inspector.exe --out reports
.\target\release\glass-demo.exe --preset ultra --dark --seconds 20
```

### Search

`search.exe` chạy ẩn, mở bằng Alt+Space (hoặc Ctrl+Space, Ctrl+Alt+Space nếu phím đã bị chiếm).
Enter mở, Ctrl+Enter hiện trong thư mục, Alt+Enter thuộc tính, Ctrl+C chép đường dẫn, Esc xóa rồi ẩn, Ctrl+Q thoát.
Cấu hình và index: `%LOCALAPPDATA%\Vitrine` (`search.json`: hotkey, phạm vi, lịch sử). `search.exe --quit` để thoát, `--safe` để chạy tối giản.

Windows Search lo `C:\Users` và Start Menu; index riêng lo các ổ và thư mục còn lại.

### Explorer

`vitrine-explorer.exe [đường dẫn]`. Ctrl+1/2/3 đổi kiểu xem, Ctrl+T/W tab, Ctrl+F lọc, Ctrl+L địa chỉ, Ctrl+H file ẩn,
F2, Del, Ctrl+Z hoàn tác, Ctrl+Shift+N thư mục mới, Alt+P xem trước, Ctrl+E mở bằng Explorer gốc.

Kéo thanh trên cùng để di chuyển cửa sổ.

Giới hạn: Recycle Bin, Network và thư mục ảo khác phải mở bằng Explorer gốc; screen reader chưa đọc được từng mục;
thuộc tính dùng hộp thoại của Windows; chọn bằng cách quét chuột (rubber band) chưa có; kéo thả và menu chuột phải
đã viết nhưng chưa có kiểm thử tự động; sao chép đè (Replace) không hoàn tác được bản cũ.

### Giới hạn của Dock và Menu Bar

- Chỉ màn hình chính. System tray và thông báo vẫn ở taskbar gốc; Dock chỉ báo cửa sổ nhấp nháy.
- Dock chưa có UI Automation: screen reader chưa đọc được icon.
- Menu Bar giữ chỗ ở đỉnh màn hình bằng AppBar (tắt được). Không tái tạo menu của từng ứng dụng.
- Nhịp khung khi phóng to: trung vị 16,6 ms nhưng P99 khoảng 48 ms, do cửa sổ đổi kích thước khi con trỏ vào.
- Chưa thử: kéo sắp xếp, xem trước cửa sổ, Dock ở cạnh trái/phải, ẩn thông minh, fullscreen, pin laptop, đổi thiết bị âm thanh.

## Baseline gốc

Chạy khi máy rảnh. Harness từ chối chạy nếu CPU nền > 25% hoặc GPU > 15%. Khoảng 25 phút; cửa sổ Explorer sẽ tự mở và đóng.

```powershell
.\target\release\benchmark.exe baseline --profile full --index-wait 300 --wait-idle 3600
start benchmark-results\report.html
.\target\release\benchmark.exe clean     # xóa bench-data và %USERPROFILE%\VitrineBench
```

## Gỡ bỏ

Chạy `vitrine.exe --quit`, đóng Explorer và Settings, rồi xóa thư mục project và `%LOCALAPPDATA%\Vitrine`.
Nếu đã chạy benchmark search, chạy `benchmark clean` trước. Không có thay đổi Registry hay startup nào cần hoàn tác.
