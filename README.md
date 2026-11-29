# Vitrine

Bộ giao diện Windows native bằng Rust, lấy cảm hứng từ macOS, chạy song song với shell gốc.
Không thay thế shell, không sửa Registry, không cần quyền Administrator.

## Trạng thái

| Phần | Trạng thái |
|---|---|
| Compatibility Inspector | Xong |
| Benchmark Harness | Chạy được: `inspect`, `generate-dataset`, `baseline`, `explorer`, `search`, `dock`, `idle`, `glass`, `custom-search`, `custom-explorer`, `report`, `clean`. Chưa có: `stress`, `compare`, `all` |
| Native baseline | Hợp lệ (2026-11-29, CPU nền 7–8%). Suite `glass` cũng đã đo lại |
| Glass engine + demo | Chạy được với DDA, Wallpaper, Flat |
| Search | Chạy được |
| Explorer (`vitrine-explorer`) | Chạy được, xem giới hạn bên dưới |
| Dock, Menu Bar, Settings, Recovery | Chưa bắt đầu |

## Build

Toolchain nằm trong `.toolchain/` (không vào git): bản standalone Rust 1.100.1 MSVC. Cần MSVC Build Tools 2022 và Windows SDK.

```powershell
. .\scripts\env.ps1
cargo build --release
cargo test --release --workspace
```

## Chạy

```powershell
.\target\release\inspector.exe --out reports
.\target\release\glass-demo.exe --preset quality        # kéo để di chuyển, Esc để đóng (khi có focus)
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

Giới hạn: Recycle Bin, Network và thư mục ảo khác phải mở bằng Explorer gốc; screen reader chưa đọc được từng mục;
thuộc tính dùng hộp thoại của Windows; chọn bằng cách quét chuột (rubber band) chưa có; kéo thả và menu chuột phải
đã viết nhưng chưa có kiểm thử tự động; sao chép đè (Replace) không hoàn tác được bản cũ.

## Baseline gốc

Chạy khi máy rảnh. Harness từ chối chạy nếu CPU nền > 25% hoặc GPU > 15%. Khoảng 25 phút; cửa sổ Explorer sẽ tự mở và đóng.

```powershell
.\target\release\benchmark.exe baseline --profile full --index-wait 300 --wait-idle 3600
start benchmark-results\report.html
.\target\release\benchmark.exe clean     # xóa bench-data và %USERPROFILE%\VitrineBench
```

## Gỡ bỏ

Chạy `search.exe --quit`, đóng Explorer, rồi xóa thư mục project và `%LOCALAPPDATA%\Vitrine`.
Nếu đã chạy benchmark search, chạy `benchmark clean` trước. Không có thay đổi Registry hay startup nào cần hoàn tác.
