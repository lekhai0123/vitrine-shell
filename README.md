# Vitrine

Bộ giao diện Windows native bằng Rust, lấy cảm hứng từ macOS, chạy song song với shell gốc.
Không thay thế shell, không sửa Registry, không cần quyền Administrator.

## Trạng thái

| Phần | Trạng thái |
|---|---|
| Compatibility Inspector | Xong |
| Benchmark Harness | Chạy được: `inspect`, `generate-dataset`, `baseline`, `explorer`, `search`, `dock`, `idle`, `glass`, `report`, `clean`. Chưa có: `stress`, `compare`, `all` |
| Native baseline | **Chưa hợp lệ**: máy bận 100% CPU lúc đo, xem `benchmark-results/contaminated` |
| Glass engine + demo | Chạy được với DDA, Wallpaper, Flat |
| Search, Explorer, Dock, Menu Bar, Settings, Recovery | Chưa bắt đầu |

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

## Baseline gốc

Chạy khi máy rảnh. Harness từ chối chạy nếu CPU nền > 25% hoặc GPU > 15%. Khoảng 25 phút; cửa sổ Explorer sẽ tự mở và đóng.

```powershell
.\target\release\benchmark.exe baseline --profile full --index-wait 300 --wait-idle 3600
start benchmark-results\report.html
.\target\release\benchmark.exe clean     # xóa bench-data và %USERPROFILE%\VitrineBench
```

## Gỡ bỏ

Đóng ứng dụng rồi xóa thư mục project. Nếu đã chạy benchmark search, chạy `benchmark clean` trước.
Không có thay đổi hệ thống nào cần hoàn tác.
