# Changelog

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
