# Kiến trúc

Máy đích: Windows 10 IoT Enterprise LTSC 2021 (19044.7846), Xeon E3-1240 v5, GTX 1080 Ti (feature level 12_1,
WDDM 2.7), một màn hình 1920×1080 60 Hz 100% DPI, SDR. Chi tiết: `reports/`.

## Quyết định và bằng chứng

| Quyết định | Lý do |
|---|---|
| Rust + `windows` 0.62.2, D3D11 + Direct2D + DirectWrite + DirectComposition | Cả bốn qua smoke test. Một device cho kính và chữ |
| Nguồn nền: Desktop Duplication → Wallpaper → Flat | WGC có viền vàng không tắt được ở 19044. `Panel` tự hạ cấp khi nguồn lỗi |
| Capture ở thread và **device riêng**, texture chia sẻ | Bản dùng chung device đã treo khi animate; chuyển sang device riêng thì hết. Nguyên nhân chính xác chưa được truy bằng debugger |
| So sánh nền bằng occlusion predicate trước khi present | Đo được: cửa sổ exclude vẫn sinh dirty rect khi present. Không có bước này: 193 lần cập nhật trong 6 s trên nền tĩnh. Có bước này: 2 lần render |
| Nhịp animation bằng `DwmFlush` | `Present(1)` và frame-latency waitable đều trả về ngay với swap chain composition trên máy này (0,35 ms mỗi vòng). `DwmFlush`: 16,7 ms |
| Chỉ copy dirty/move rect, giới hạn nhịp trên mọi lần thức | Desktop bận không làm capture vượt `background_fps` |
| Nén độ sáng trong shader (`misc.w`) | Không có nó, kính tối trên nền trắng chỉ đạt 1,9:1; test ép ≥ 4,5:1 trên từng pixel |
| HLSL biên dịch trong `build.rs` | Runtime không cần `d3dcompiler_47.dll` |
| Search: dùng Windows Search trước | Service đang chạy, 429.851 mục; truy vấn tên file 3,5–10 ms với tập 1.000 file khi index đầy đủ (lần thử ngắn, trước khi máy bận). Cần đo lại ở 10.000 và có fallback khi index tạm dừng |

## Quy trình (process)

Chưa benchmark đơn/đa tiến trình. Hướng dự kiến: một host cho Dock + Search + Menu Bar (dùng chung capture và device),
Explorer là tiến trình riêng để lỗi shell extension không kéo sập Dock.

## Cấu trúc hiện có

```
crates/platform-windows  Win32 RAII, metrics, PDH, Windows Search (ADODB)
crates/compatibility     33 probe + profile
crates/theme             token, preset, spring (không phụ thuộc Windows)
crates/glass-engine      capture, blur, kính, surface, panel
apps/inspector  apps/benchmark  apps/glass-demo
```

Khác với đề xuất ban đầu: chưa tạo crate rỗng cho phần chưa viết; `render-engine` gộp vào `glass-engine` vì hiện chỉ có một người dùng.

## Giới hạn đã biết

- Backend DDA: cửa sổ kính không có trong ảnh chụp hoặc chia sẻ màn hình. Chỉ hỗ trợ màn hình chính không xoay.
- Khúc xạ lấy mẫu từ nền đã blur, không phải từ nền nét.
- Panel có kích thước cố định; chưa đổi DPI động (PMv2 đã bật, máy chỉ có 100%).
- Mất device: demo thoát sạch, chưa tự dựng lại.
- Đã viết nhưng chưa kiểm thử: khóa phiên, sleep/resume, tắt màn hình, đổi độ phân giải, UAC secure desktop, RDP, đa màn hình.
- Thông báo shell (`SHChangeNotifyRegister`) không nhận được sự kiện trong probe: Explorer sẽ dùng `ReadDirectoryChangesW`.
- ETW kernel, WPR, PresentMon cần quyền cao hơn nên dropped frame, DPC, bộ nhớ DWM là N/A.
