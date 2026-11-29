# Nghiên cứu công nghệ

Ngày đọc nguồn: 2026-11-29. "Đo" nghĩa là kết quả probe chạy trên máy đích (`reports/compatibility-matrix.json`).

## Nền tảng

| Chủ đề | Kết luận | Nguồn |
|---|---|---|
| Rust | 1.100.1 stable MSVC, dùng bản standalone trong `.toolchain/` | static.rust-lang.org, SHA-256 đã kiểm |
| windows-rs | Ghim `windows` 0.62.2. 0.100 mới phát hành cho các crate con (`windows-core`), chưa có crate `windows` | crates.io index; [#4867](https://github.com/microsoft/windows-rs/issues/4867) |
| Phân phối | `+crt-static`: không cần VC redistributable. HLSL biên dịch lúc build, runtime không nạp `d3dcompiler` | - |

## Nguồn hậu cảnh cho kính

| Phương án | Build tối thiểu | Đo trên máy này | Quyết định |
|---|---|---|---|
| Windows Graphics Capture | 18362 | Chạy được, nhưng `IsBorderRequired` không tồn tại nên viền vàng của hệ thống không tắt được ([tài liệu](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.isborderrequired): build 20348+) | Loại |
| Desktop Duplication + `WDA_EXCLUDEFROMCAPTURE` | 19041 cho cờ exclude | Cửa sổ exclude biến mất và pixel của cửa sổ **phía sau** được trả về đúng | Backend chính |
| Wallpaper texture | - | WIC + D3D11 | Fallback 1 |
| Vật liệu phẳng | - | - | Fallback 2 |
| Mica native | 22621 | `E_INVALIDARG` | Không khả thi |
| `SetWindowCompositionAttribute` (Acrylic) | - | Không đo | Loại: API cho blur này không được công bố chính thức |

Hệ quả của [`WDA_EXCLUDEFROMCAPTURE`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowdisplayaffinity):
cửa sổ kính không xuất hiện trong ảnh chụp và bản chia sẻ màn hình của người dùng khi backend này hoạt động.
Đây là giới hạn thật. Với backend Wallpaper hoặc Flat, cờ được gỡ.

[Desktop Duplication](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api) luôn trả BGRA8,
cung cấp dirty/move rect, và giao bề mặt chưa xoay ở màn hình xoay. Vì vậy engine chỉ copy dirty rect và từ chối màn hình xoay.

## Dự án tham khảo

Không dự án nào được sao chép mã.

| Dự án | License | Ghi nhận |
|---|---|---|
| [alphamerics/liquid-glass](https://github.com/alphamerics/liquid-glass) | MIT | Rust + D3D11, dual Kawase, SDF, một `glass-broker` dùng chung capture. Dùng WGC nên gặp viền vàng ở 19044. Dự án nhỏ (12 commit) |
| JamBamm/liquiddx11 | Không rõ | URL trả 404, không đọc được |
| [ShaderGlass](https://github.com/mausimus/ShaderGlass) | GPL-3.0 | WGC + D3D11. Chế độ kính desktop cần 19041. License không tương thích với việc tái dùng ở đây |
| [Seelen UI](https://github.com/eythaann/Seelen-UI) | AGPL-3.0 | Cần WebView runtime: trái ràng buộc dự án |
| [Slint](https://github.com/slint-ui/slint) | GPLv3 / royalty-free / thương mại | Renderer femtovg (OpenGL), Skia, software. Không chia sẻ trực tiếp device D3D11 với engine kính |
| [iced](https://github.com/iced-rs/iced) | MIT | wgpu hoặc tiny-skia; tự nhận là thử nghiệm |
| [egui](https://github.com/emilk/egui) | MIT/Apache-2.0 | Immediate mode, wgpu |
| [Everything SDK](https://www.voidtools.com/support/everything/sdk/) | Không ghi trên trang SDK | Bắt buộc client Everything đang chạy; máy này không có |
| [PresentMon](https://github.com/GameTechDev/PresentMon) | MIT | Cần quyền admin hoặc nhóm Performance Log Users; thời gian GPU kém chính xác khi bật HAGS (máy này có `HwSchMode=2`) |

Chưa nghiên cứu: Lightbar, WinRust, tài liệu WWDC của Apple. WebGPU/OpenGL làm nền UI bị loại vì engine cần chia sẻ
một device D3D11 giữa capture, kính và chữ (Direct2D); chi phí runtime của Slint/iced/egui **chưa được đo** ở đây.
