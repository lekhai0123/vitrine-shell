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
| Search lai | Windows Search chỉ phủ `C:\Users` và Start Menu; `C:\Project`, `D:`, `E:` ngoài phạm vi và scope không được sửa. Phần còn lại dùng index tên file memory-mapped: 508.488 mục, dựng 79 s ở ưu tiên nền, 23 MiB trên đĩa. Không dùng MFT, không cần admin |
| Explorer dùng Wallpaper glass ở sidebar, không capture | Cửa sổ mở cả ngày, vẫn hiện trong ảnh chụp, không tốn GPU khi đứng yên |
| Thao tác file qua `IFileOperation`, undo từ sink | Hộp thoại tiến trình, xung đột, UAC của Windows; undo dựa trên việc shell thực sự đã làm |
| IME tắt ngoài ô nhập của Explorer | Bộ gõ Windows nuốt phím type-ahead (phát hiện khi thử thật) |

## Quy trình (process)

Mỗi component một tiến trình, `vitrine.exe` giám sát (private WS 0,7 MiB). Lý do: crash cách ly, và Desktop Duplication giới hạn
một duplication cho mỗi output mỗi tiến trình. Chỉ Dock (và Search, Quick Settings khi đang hiện) capture; Menu Bar và Explorer dùng wallpaper.
Phương án một tiến trình chưa được benchmark.

Cấu hình giao diện là một file JSON; ghi nguyên tử rồi phát message đã đăng ký, mọi app nạp lại.

## Vật liệu kính

- Tint bình phương theo độ trong, vì trộn trắng trong không gian tuyến tính làm kính đục ngay từ 10%.
- Nền mờ và nền nét được pha theo `frost`; rìa luôn trong hơn giữa.
- Màu kính và chữ cố định theo Light/Dark/Auto (theo Windows). Tùy chọn *Adapt to background* (mặc định tắt, chỉ ở Auto) cho mỗi bề mặt đổi theo độ sáng phía sau, có hysteresis.
- `legibility`: 0 cho bề mặt chỉ có icon; với bề mặt có chữ là thanh trượt của người dùng (mặc định 60%).
  Test tương phản 4,5:1 chạy ở mức 100%; **ở mức mặc định không bảo đảm AA trên mọi nền**.

## Cấu trúc hiện có

```
crates/platform-windows  Win32 RAII, metrics, PDH, Windows Search (ADODB)
crates/compatibility     33 probe + profile
crates/theme             token, preset, spring (không phụ thuộc Windows)
crates/glass-engine      capture, blur, kính, surface, panel
crates/ui                theme hệ thống, chữ, ô nhập, IME, clipboard, shell action
crates/search-engine     fold, score, calc, index, crawl, engine
crates/file-system       liệt kê, sắp xếp, thao tác + undo, data object, menu shell
apps/inspector  apps/benchmark  apps/glass-demo  apps/search  apps/vitrine-explorer
apps/dock  apps/menu-bar  apps/settings  apps/vitrine
```

Khác với đề xuất ban đầu: không tạo crate rỗng; `render-engine` gộp vào `glass-engine`; binary Explorer tên
`vitrine-explorer` để không trùng `explorer.exe`.

## So sánh với native (máy rảnh, n = 30; 10 với 100.000 file)

| Ca | Native | Vitrine | Ghi chú |
|---|---|---|---|
| Explorer warm, mục đầu tiên, 1.000 file | 386 ms | 126 ms | Cả hai: tiến trình đã chạy sẵn |
| Explorer warm, đủ 100.000 file | 607 ms | 260 ms | |
| Explorer cold start | N/A | 316–382 ms | Không thể đo native nếu không tắt shell |
| Search prefix, tập đầy đủ | 46 ms | 1,5 ms | Native qua OLE DB liên tiến trình; Vitrine đo trong tiến trình |
| Dock/Taskbar đổi cửa sổ, 10 cửa sổ | 23,7 ms (UIA Invoke) | 30,2 ms (chuột thật) | Hai đường nhập khác nhau, và nhiễu theo bước 16 ms: không kết luận |
| Dock/Taskbar đổi cửa sổ, 25 cửa sổ | 27,7 ms | 16,3 ms | Như trên |
| Dock: CPU nghỉ, private WS | không tách được khỏi explorer.exe | 0,08–0,17%, 20,5 MiB | Balanced, capture bật |
| Search không có kết quả | 2,8 ms | 2,7 ms | |
| RAM Explorer (private WS) | không tách được khỏi shell | 46–56 MiB warm | explorer.exe 44 MiB gồm cả taskbar và desktop |
| RAM Search ẩn (private WS) | SearchApp 104 MiB | 24 MiB | Chưa gồm dịch vụ Windows Search mà cả hai cùng dùng; SearchApp có nhiều tính năng hơn |

Private bytes (commit) cao hơn nhiều: Explorer 146–200 MiB, Search 131–137 MiB. Phần tách ra do driver đồ họa chưa được đo.
Tính năng không tương đương hoàn toàn; xem giới hạn trong README.

## Giới hạn đã biết

- Backend DDA: cửa sổ kính không có trong ảnh chụp hoặc chia sẻ màn hình. Chỉ hỗ trợ màn hình chính không xoay.
- Khúc xạ lấy mẫu từ nền đã blur, không phải từ nền nét.
- DPI khác 100% đã viết nhưng chưa kiểm thử (máy chỉ có 100%).
- Mất device: Search và Explorer tự dựng lại một lần (chưa kiểm thử bằng sự cố thật); demo thoát sạch.
- Đã viết nhưng chưa kiểm thử: khóa phiên, sleep/resume, tắt màn hình, đổi độ phân giải, UAC secure desktop, RDP, đa màn hình.
- Thông báo shell (`SHChangeNotifyRegister`) không nhận được sự kiện trong probe: Explorer sẽ dùng `ReadDirectoryChangesW`.
- ETW kernel, WPR, PresentMon cần quyền cao hơn nên dropped frame, DPC, bộ nhớ DWM là N/A.

## Cửa sổ bị loại khỏi ảnh chụp: hai bẫy đã đo (build 19044)

- `WDA_EXCLUDEFROMCAPTURE` + `SetWindowRgn`: vùng đó thành **đen** trong mọi ảnh chụp, kể cả Desktop Duplication của chính kính.
  Dock vì vậy tách cửa sổ vẽ (cho chuột xuyên qua) và cửa sổ nhận chuột (`VitrineDockInput`, alpha 1/255).
- Ẩn rồi hiện lại cửa sổ: affinity về 0 khi ẩn, và khi hiện lại vùng đó **đen 100%** cho tới khi đặt lại affinity; đặt lại mỗi lần thì cửa sổ nháy.
  Vì vậy panel đóng không bị ẩn mà được cất ở (-32000, -32000) với độ mờ 0 (`Panel::park`), mở thì đặt lại chỗ rồi hiện dần (`Panel::reveal`).
- Cửa sổ kính "live" vắng mặt trong ảnh chụp, trừ Win+Shift+S: tiến trình ScreenClippingHost tạo cửa sổ đầu tiên khoảng 80 ms sau khi bấm,
  còn ảnh được chụp sau đó (lớp phủ hiện ở khoảng 570 ms). `ui::snip` nghe sự kiện tạo cửa sổ (không theo dõi bàn phím), bỏ loại trừ và
  cho capture nghỉ để kính không chụp chính nó; hết lớp phủ thì đặt lại. PrtSc và phần mềm chụp khác không có tín hiệu kịp thời.
  Settings > Appearance > *Fixed look* dùng `Backend::Clear`: hiện trong mọi ảnh, không trễ, không blur hay khúc xạ. Mức Light cũng vậy.
