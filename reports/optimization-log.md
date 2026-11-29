# Optimization log

Chỉ ghi thay đổi có số đo trước và sau, cùng máy. "Busy" = đo khi CPU bận 100% bởi tiến trình khác.

| Thành phần | Nguyên nhân gốc | Trước | Sau | Điều kiện |
|---|---|---|---|---|
| Glass | Present của cửa sổ exclude vẫn tạo dirty rect, capture tự kích hoạt lại | 195 render / 6 s trên nền tĩnh | 2 | Busy |
| Glass | `Present(1)` không chặn trên swap chain composition | 0,35 ms/khung (không giới hạn) | 16,65 ms (`DwmFlush`) | Busy |
| Capture | Lần thức không liên quan không bị giới hạn nhịp | ~60 wake/s | ~21 wake/s (cap 30 fps) | Busy |
| Search, typo, 1 triệu tên | Cấp phát mỗi ứng viên; cho phép typo cả trong số | 987 ms | 4,4 ms | Rảnh |
| Search, AND không khớp, 1 triệu tên | Rơi vào nhánh typo với token số | 1.572 ms | 5,1 ms | Rảnh |
| Search, khớp mọi dòng, 1 triệu tên | Quét tuần tự | 128 ms | 39 ms (4 luồng, chỉ khi ≥ 100.000 dòng) | Rảnh |
| Search, độ chính xác của so sánh | Index custom chỉ 10.000 tên so với catalog 440.000 | không công bằng | độn tới cùng quy mô | Rảnh |
| Dock, nhịp khung khi phóng to | Làm mới nền chen giữa animation; số đo lẫn cả lần vẽ do nền đổi | 22,5 ms | 16,6 ms (P95 26, P99 48) | Rảnh |
| Dock, nhịp khung chỉ rê chuột | Đổi kích thước swap chain khi con trỏ vào; nay cửa sổ cố định, chỉ đổi window region | không đo riêng | P99 18,3 ms (Performance), 19,5 ms (Balanced), 0/1292 khung trên 25 ms | Rảnh |
| Dock, nhịp khung trong benchmark đổi cửa sổ | Như trên | P99 48,1 ms (n=131) | P99 42,5 ms (n=96): không kết luận | Rảnh |
| Dock, tách cửa sổ nhận chuột | Đo lại bài rê chuột | P99 18,3 / 19,5 ms | P99 18,3 ms (Performance, n=645), 33,3 ms (Balanced, n=623, 19 khung trên 25 ms): Balanced kém hơn, chưa rõ do thay đổi hay do nền đang chạy | Máy đang dùng |

Ghi chú: ở hai dòng typo và AND, quy tắc khớp cũng đổi (token chứa chữ số phải khớp chính xác), nên không chỉ là tối ưu mã.
