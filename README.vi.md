# Vitrine

Bộ giao diện Windows native bằng Rust, lấy cảm hứng từ macOS, chạy song song với shell gốc.
Không thay thế shell, không cần quyền Administrator. Tùy chọn ẩn taskbar (mặc định tắt) dùng trạng thái auto-hide của Windows và hoàn tác được.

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

**Ctrl+Alt+Shift+Backspace**: phím khẩn cấp, tắt toàn bộ Vitrine. Explorer gốc luôn còn nguyên; taskbar nếu đang bị ẩn sẽ hiện lại.
Mọi thành phần ghi lỗi, panic và crash vào cùng nhật ký (không ghi tên file hay tiêu đề cửa sổ). Component crash 3 lần trong một phút thì chuyển sang safe mode, thêm 3 lần nữa thì dừng. Nhật ký: `%LOCALAPPDATA%\Vitrine\vitrine.log`.
Không có gì tự chạy cùng Windows, trừ khi bật Settings > General > Start with Windows (một shortcut trong thư mục Startup).

### Tùy chỉnh giao diện

`settings.exe` (hoặc menu ở góc trái Menu Bar, chuột phải trên Dock): độ trong, blur, khúc xạ, tán sắc, ánh sáng, độ dễ đọc,
bo góc, chất lượng, sáng/tối, màu nhấn, kích thước/phóng to/vị trí/ẩn của Dock, Menu Bar. Áp dụng ngay cho mọi app đang chạy.
"Reset to defaults" để về mặc định. File: `%LOCALAPPDATA%\Vitrine\appearance.json`.

### Dock

Bấm để mở, chuyển hoặc thu nhỏ; bấm lại để xoay vòng cửa sổ; Shift+bấm hoặc chuột giữa mở cửa sổ mới; cuộn chuột trên icon để
đi qua các cửa sổ; dừng chuột để xem trước; kéo để sắp xếp, kéo ra ngoài để bỏ ghim. Thư mục ghim mở dạng stack (16 mục mới nhất).
Thả file lên app để mở bằng app đó, lên thư mục để chuyển vào (Ctrl: sao chép), lên Thùng rác để xóa; thả exe, lnk hoặc thư mục
vào khoảng trống giữa các nhóm icon để ghim.

**Tự ẩn** (Settings > Dock > Auto-hide): *When covered* (mặc định) ẩn khi có cửa sổ che, *Always* luôn ẩn, *Never* không ẩn. Đưa chuột
chạm mép màn hình để hiện lại. Dock nổi trên ứng dụng và không chiếm chỗ; muốn giữ chỗ thì bật *Reserve screen space* cùng *Never*.

**Ẩn taskbar Windows** (mặc định tắt): Settings > Dock > Hide Windows taskbar, hoặc chuột phải trên Dock. Cách làm: bật auto-hide
chính thức rồi ẩn cửa sổ taskbar. Explorer không bị sửa, Start menu vẫn mở bằng phím Win. Khi taskbar ẩn, **khay hệ thống không
truy cập được**; chọn Show Windows taskbar để lấy lại.
Trạng thái cũ được ghi trước khi đổi; tiến trình canh trả taskbar về khi Dock thoát, crash hoặc bị kill. Nếu cả hai cùng bị kill:
`dock.exe --restore-taskbar`, hoặc mở lại Dock khi đã tắt tùy chọn. Màn hình phụ giữ taskbar riêng.

### Menu Bar

Vùng trạng thái mở **Control Center**: mạng, Stay awake (màn hình và máy không tự ngủ), micro, sáng/tối, âm lượng chung và từng app, media đang phát, chụp màn hình,
khóa máy. Đồng hồ mở **Today**: lịch, media, CPU/RAM/ổ đĩa, nút mở thông báo Windows. Ô hẹp ở cuối thanh hiện hoặc khôi phục desktop như Win+D. Menu góc trái có ngủ, đăng xuất, khởi động lại, tắt máy.

### Overview, Launchpad, góc nóng

| Phím | Việc |
|---|---|
| Ctrl+Alt+Up / Down | Mọi cửa sổ / cửa sổ của app hiện tại |
| Ctrl+Alt+A | Launchpad (gõ để lọc, chuột phải để ghim vào Dock) |
| Ctrl+Alt+D | Hiện desktop |

**Launchpad**: kéo icon lên nhau để tạo nhóm, kéo để đổi chỗ (kéo sát mép để sang trang), bấm tên nhóm để đổi tên. Link web, trợ giúp, file cấu hình
không hiện trên lưới nhưng gõ vẫn tìm ra. Chuột phải: quyền quản trị, vị trí tệp, ẩn, gỡ. Không có app khớp thì Enter chuyển sang Search. Lưu ở `launchpad.json`.

Control Center có nút **Hiện khi chia sẻ màn hình**; vào phiên Remote Desktop của Windows thì tự bật tạm (chưa thử phiên thật).

Góc nóng đặt trong Settings > Corners, mặc định tắt. Phím tắt và góc nóng chỉ hoạt động khi Dock đang chạy.

### Explorer: Overview và hai khung

Mở không kèm đường dẫn sẽ vào **Overview** (Alt+Home): dung lượng từng ổ (cam khi trên 85%, đỏ khi trên 95%), thư mục chính, mục gần đây.

**F3** chia đôi cửa sổ thành hai cây thư mục. F6 hoặc Tab đổi khung, F7 chép và F8 chuyển mục đang chọn sang khung kia, nút ⇄ đổi chỗ;
kéo thả qua lại cũng được, Ctrl+Z hoàn tác. Chuột phải thư mục: *Open in other pane*. Kéo vạch giữa để đổi tỉ lệ. Dạng cột không dùng được khi chia đôi.

Ctrl+B ẩn/hiện sidebar; kéo mép để đổi độ rộng; bấm tiêu đề nhóm để gập. Chuột phải vào ổ đĩa hoặc mục sidebar mở menu Windows.

### Explorer: tính năng thêm

Space: Quick Look. F2 khi chọn nhiều mục: đổi tên hàng loạt, xem trước ngay trong danh sách, Ctrl+Z hoàn tác. Ctrl+Alt+1..7: thẻ màu
(0 để bỏ); lưu ở `tags.json`, không sửa file được gắn thẻ. **F9** khi chia đôi: so sánh hai thư mục, chọn chiều chép từng mục, chỉ chép chứ không xóa; file bị thay vào Thùng rác, Ctrl+Z hoàn tác tất cả.
Kéo ở vùng trống hoặc cột ngoài tên: chọn bằng khung. Ctrl+Shift+T: mở lại tab.
Ctrl+Shift+C: chép đường dẫn. F4: terminal. Bảng thông tin và Quick Look đếm dung lượng thư mục.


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
- UI Automation: Dock, Explorer, Search, Settings, Control Center, Today, Launchpad, Overview (đã kiểm bằng script; chưa thử với Narrator/NVDA).
- Đã giả lập bằng thông điệp: ngủ/thức, khóa máy, đổi màn hình, đổi nguồn điện, taskbar tạo lại. 150% DPI kiểm bằng `VITRINE_DPI=144`, chưa thử màn hình thật.
- Menu Bar giữ chỗ ở đỉnh màn hình bằng AppBar (tắt được). Không tái tạo menu của từng ứng dụng.
- Nhịp khung khi rê chuột: P50 16,6, P99 18–20 ms (n ≈ 645). Khi vừa rê vừa đổi cửa sổ: P99 42 ms (n = 96).
- Chưa thử: đa màn hình, sleep/resume, RDP, DPI khác 100%, explorer.exe khởi động lại khi taskbar đang ẩn, tắt/khởi động lại máy từ menu, media đang phát, mixer (máy không có thiết bị ra âm thanh), pin laptop.

## Baseline gốc

Chạy khi máy rảnh. Harness từ chối chạy nếu CPU nền > 25% hoặc GPU > 15%. Khoảng 25 phút; cửa sổ Explorer sẽ tự mở và đóng.

```powershell
.\target\release\benchmark.exe baseline --profile full --index-wait 300 --wait-idle 3600
start benchmark-results\report.html
.\target\release\benchmark.exe clean     # xóa bench-data và %USERPROFILE%\VitrineBench
```

## Gỡ bỏ

Nếu đã bật Chạy cùng Windows, tắt nó trong Settings > Chung trước (xóa tác vụ đăng nhập "Vitrine (tên người dùng)" trong Task Scheduler, hoặc lối tắt `Vitrine.lnk` trong thư mục Startup).
Chạy `vitrine.exe --quit`, đóng Explorer và Settings, rồi xóa thư mục project và `%LOCALAPPDATA%\Vitrine`.
Nếu đã chạy benchmark search, chạy `benchmark clean` trước. Không có thay đổi Registry nào cần hoàn tác.
