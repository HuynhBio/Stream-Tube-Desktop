# Changelog

## HuynhBioPatch-0.0.2 (2026-12-25)

### Thuật toán lấy nguồn & Phát video
- **Khắc phục triệt để bộ giải JS YouTube (`yt-dlp/ejs 0.9.0+`)**: Cập nhật lớp bootstrap hỗ trợ định dạng `lib.lib` + `require("meriyah" | "astring")` + `jsc.default(...)`, sửa lỗi `Dynamic require of "meriyah" is not supported` trên Deno 2.9+, bổ sung polyfill `structuredClone` cho QuickJS và tự động chuyển dự phòng từ Deno sang QuickJS tích hợp khi cần.
- **Tăng tốc `yt-dlp` và mở luồng Adaptive DASH EDL**:
  - Bỏ bước khởi chạy lạnh `yt-dlp --version` khi xác thực trực tiếp được tệp thực thi trên đĩa hoặc trong `PATH`.
  - Trích xuất trực tiếp dung lượng byte chính xác từ tham số `&clen=` đã ký trên URL `googlevideo.com`, loại bỏ 2 lượt thăm dò `probe_len()` (`Range: bytes=0-0`) chặn đầu trên cả video và audio.
  - Bổ sung **tải trước song song chunk đầu (`prefetch_adaptive_opening`)** cho cả luồng Adaptive EDL và Muxed (tái sử dụng chunk âm thanh khi đổi độ phân giải video), kết hợp giới hạn `demuxer-lavf-analyzeduration=1.0`.
  - Hạ ngưỡng nhận diện Node.js xuống `>= 18.0.0` cho `--js-runtimes` của `yt-dlp`, thêm `--no-color` và `--socket-timeout 10`, đồng thời rút gọn vòng lặp thử mù của client `iOS` từ 5 xuống tối đa 2 lần.
- **Sửa lỗi đứt luồng phát & tăng độ ổn định**:
  - Sửa lỗi phân loại `hls_only` cho video VOD chỉ có playlist `.m3u8` (tránh rơi nhầm vào Adaptive EDL `/s/{id}` gây `HTTP 502 Bad Gateway`) và tái sử dụng cache VOD master playlist trong `hls_variants()`.
  - Nối chuỗi dự phòng tự động sang `yt-dlp` cho tất cả các chế độ client (`TV`, `visionOS`, `Android VR`).
  - Ngắt lỗi sớm trên proxy khi nhận `HTTP 403` (sau `FRESH_URL_WAIT`) hoặc `404`/`410` thay vì chờ thêm 12.5 giây backoff, và sửa lỗi tùy chọn `demuxer-lavf-o` có dấu phẩy làm hỏng lệnh `loadfile` của `libmpv`.

### Giao diện, Hiệu ứng & Cài đặt
- **Hệ thống chuyển động GPU đa nền tảng**: Thiết kế lại ngăn kéo menu trượt kiểu YouTube web và toàn bộ hiệu ứng chuyển cảnh chạy qua GPU (không gây giật bố cục lưới trên Windows, Linux Wayland và X11) với 4 chế độ tùy chọn trong Cài đặt (*Tiêu chuẩn*, *Uyển chuyển*, *Tối giản*, *Tắt*).
- **Thanh điều khiển trên cùng thích ứng & Đa cửa sổ**: Tự động thu gọn khoảng cách và gom biểu tượng phụ vào menu tràn khi thu hẹp cửa sổ để không mất nút truy cập nhanh; cửa sổ mới mở ra kế thừa đúng kích thước cửa sổ gốc và tự căn gọn trong vùng làm việc màn hình để không che mất nút đóng `×`.
- **Nâng cấp trải nghiệm Cài đặt**:
  - Tự động phát hiện **Trình phát bên ngoài** đã cài trên máy (VLC, mpv, MPC-HC/BE, PotPlayer, Celluloid, Haruna, Flatpak...) kèm nút chọn tệp thực thi trực tiếp.
  - Thêm nút **Chọn thư mục** / **Mở thư mục** gốc cho *Thư mục tải xuống* và *Thư mục lưu offline*.
  - Khắc phục menu dịch nhanh góc trên bị đè lên biểu tượng quả địa cầu; hiển thị nổi không bị khung che và tự cuộn tới mục đang chọn ở tất cả các menu thả xuống trong Cài đặt.
  - Cập nhật cài đặt phím tắt đầy đủ và tinh chỉnh các giá trị mặc định tối ưu (*Khôi phục trạng thái trước khi tắt*, *Ẩn thanh tab khi chỉ có 1 tab*, *Bật trình phát thu nhỏ khi cuộn trang*, *Hiển thị tiêu đề trong trình phát*, *Bật xem offline mặc định ở 720p*).

### Kiểm định QA, Ngôn ngữ & Kiểm thử
- **Hoàn tất rà soát QA toàn diện (`NEW-01` → `SYS-05`)**: Xử lý toàn bộ các lỗi logic, hồi quy giao diện và đồng bộ bản dịch phát hiện qua kiểm định mã nguồn.
- **Đồng bộ 16 ngôn ngữ**: Đồng bộ trọn vẹn **1.248 khóa** giao diện trên cả 15 tệp bản dịch và tiếng Anh (`0` thiếu, `0` thừa, `0` lỗi tham số).
- **Kiểm thử tự động**: Bổ sung unit test cho bộ giải `ejs 0.9+`, phân tích `clen=`, phân loại `hls_only`, tải trước song song `prefetch_adaptive_opening` và tùy chọn `libmpv` (**295/295** unit test đạt + xác thực trực tiếp trên Deno 2.9.10 & QuickJS).

---

## HuynhBioPatch-0.0.1 (2026-12-22)

### Tính năng mới & Giao diện
- **Trình phát thu nhỏ khi cuộn trang**: Tự động hiện mini player khi cuộn trang xem video xuống phần bình luận; nút phóng to cuộn ngược lên video, nút `X` ẩn không dừng phát (chỉ hiện lại sau khi cuộn lên thấy lại video), không hiện ở chế độ toàn màn hình / Âm nhạc, có công tắc bật/tắt trong *Cài đặt → Trình phát → Trình phát thu nhỏ khi cuộn trang*.
- **Thanh tiêu đề & tên kênh kiểu YouTube**: Nâng cấp tùy chọn *Hiển thị tiêu đề video trong trình phát* thành thanh gradient phủ cạnh trên kèm tên kênh, tự phóng to khi toàn màn hình, tự cắt gọn bằng dấu `…` với tiêu đề dài và ẩn cùng thanh điều khiển.
- **Tối ưu menu Cài đặt 8 mục**: Tổ chức lại 14 mục cài đặt rời rạc thành **8 mục** có chia thẻ nhóm con rõ ràng (*Chung & Giao diện*, *Trình phát*, *Phụ đề & Dịch thuật*, *Bảng tin & Bộ lọc*, *SponsorBlock & DeArrow*, *Phím tắt*, *Tải xuống & Ngoại tuyến*, *Quyền riêng tư, Mạng & Dữ liệu*), gom công cụ ngoài (`yt-dlp`, `FFmpeg`) vào một thẻ duy nhất và tự ẩn nhóm trống khi tìm kiếm.
- **Cải tiến công cụ dịch nhanh**: Bổ sung tùy chỉnh **ngôn ngữ nguồn** (tự nhận diện hoặc chọn thủ công), gom 16 ngôn ngữ ứng dụng lên đầu + menu phụ *Ngôn ngữ khác*, đồng bộ giao diện menu dịch nhanh góc trên bên phải theo chủ đề ứng dụng.
- **Giữ nguyên kích thước phụ đề khi bật dịch**: Khớp tỷ lệ chữ và vị trí lớp phụ đề dịch theo thời gian thực với phụ đề gốc của `libmpv`.

### Sửa lỗi & Cải tiến trải nghiệm
- **Livestream**: Luôn mở livestream ngay tại **mép trực tiếp** (bỏ qua vị trí lưu *Tiếp tục từ chỗ dừng lần trước*); mở rộng nút `● LIVE` lớn hơn, luôn có nền hover và nhảy thẳng tới giây mới nhất của buổi phát sóng.
- **Picture-in-Picture & Mini-player**: Cố định mở ở góc dưới bên phải đúng màn hình đang chứa cửa sổ Stream Tube, sửa lỗi chỉ phát âm thanh do lệch trạng thái `audio_only`, và khôi phục đúng hiện trạng tab/video khi phóng to từ PiP.
- **Sửa lỗi danh sách & Tab nền**: Thu gọn vùng nhận click của liên kết tên kênh trong các dòng danh sách (playlist, video liên quan, tìm kiếm, thẻ lưới) đúng bằng chiều rộng chữ; giữ đúng thứ tự mở cho các tab nền (chuột giữa / `Ctrl+Click`) giống trình duyệt.
- **Enhanced bitrate**: Chỉ ghi đè ưu tiên codec VP9/AV1 khi có luồng YouTube Premium thực sự (`itag 616` / `356`).
- **Sửa lỗi crash & tối ưu logic**: Khắc phục lỗi panic `AppView` khi nhấn `Shift+N` / `Ctrl+N`, tách biệt cache và ngôn ngữ nguồn giữa dịch phụ đề / live chat / bình luận, thêm fallback tiếp nối live chat, đồng bộ chế độ chỉ âm thanh giữa các tab và tối ưu cache kết nối X11 trên Linux.
- **Sửa lỗi biên dịch trên Linux**: Sửa lỗi lệch kiểu `Result` khi gọi `get_window_attributes` của `x11rb` trên Arch Linux.

### Bảo mật, Ngôn ngữ & Tài liệu
- **Vá lỗ hổng bảo mật**: Ghim phiên bản trình giải JS YouTube (`yt-dlp/ejs`) kèm xác thực SHA-256, chạy sandbox (Deno không cấp quyền hoặc QuickJS tích hợp, chỉ cập nhật thủ công hoặc khi giải mã lỗi); siết chặt kiểm tra liên kết `http`/`https`, giải nén `FFmpeg` an toàn và thêm `--` chống chèn tham số cho trình phát ngoài.
- **Đồng bộ 16 ngôn ngữ**: Đồng bộ đầy đủ toàn bộ khóa giao diện trên cả 15 tệp bản dịch và tiếng Anh (`1223` khóa, `0` lỗi).
- **Cập nhật phiên bản & tài liệu**: Nâng phiên bản lên `HuynhBioPatch-0.0.1` (`0.0.1+HuynhBioPatch`), cập nhật `README.md`, `README.vi.md` và bộ cài đặt Windows.
