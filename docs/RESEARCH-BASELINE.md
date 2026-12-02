# Mốc tiếp tục nghiên cứu HEXUDON

Nghiệm thu ngày 02/12/2026. Nhánh `master` là mốc bắt đầu vòng sau. Bản thi đấu đã kiểm định có SHA-256 `24372205dfa390e5881e043abf0439816f1ab1d0ee43dc0abf0be8e50ffbf5f1`. Mốc đo trước vòng nghiệm thu là `df18261` cộng bản tích hợp P0–P3 đã đóng băng.

## Phần đã hợp nhất

- Giữ bản tích hợp xử lý ACK và deadline, chọn vai có giới hạn thời gian, tái sử dụng APSP và đường đi tĩnh, kiểm strict incumbent, cùng các tối ưu set packing đã có bằng chứng đối chiếu.
- Đưa `hexudon-check` vào mã nguồn chính. `replay` xác minh lịch lệnh solo đã lưu. `timed` trả mã `75` ngay khi khóa đang bận, với `--wait` là lựa chọn riêng của người điều phối. Kiểm tra xác định chạy trực tiếp.
- Ghép hai ca hồi quy Rust của Q1. Server local giữ thứ tự slot trong nhóm hòa điểm khi có đội thiếu thời gian. Bộ so cặp đánh dấu trường hợp này là chưa đủ dữ liệu xếp hạng.

Kiểm tra nghiệm thu gồm 143 test Rust, build release của solver và checker, 12 strict replay đã lưu, một replay bị sửa cố ý, và hai chế độ khóa benchmark. Bản build nghiệm thu được lưu dưới `verification/` trong kho cùng cấp. Binary thi đấu dùng checksum đã công bố ở đầu tài liệu.

## Kết quả dùng để ra quyết định

| Hạng mục | Kết luận và phạm vi |
| --- | --- |
| Chung kết chính thức `final_m1` | Tokyo `25/159/171`, Akashi `25/156/172`. Ba số là loại toàn trận, tổng loại tính theo ngày, và số phần. Tokyo xếp trên nhờ tiêu chí thứ hai. Điều kiện thi khác các phòng local, nên chưa xác lập HEXUDON vượt hai đội. |
| Bản tích hợp hiện hành | Kết quả đã lưu cho VN Practice là `1595/1600` lượt loại, không có ngày lỗi, ở cấu hình `1.5 s`, 16 luồng. Trên Q05 L-STD bốn đội, riêng cơ chế giới hạn thưởng nhiên liệu dư cho hai lượt đổi ghế tăng `25` và `15` phần. Đây là hai phạm vi đo riêng. |
| Ứng viên tanker cuối ngày | Trên bốn lượt holdout `semi_m3` và `Q11`, ứng viên thắng một và thua ba lượt. Thử nghiệm sửa đuôi theo lịch tanker cố định chọn mới `0/46` lượt. Cả hai ứng viên nằm trong kho nghiên cứu. |
| Tuyến gặp tanker sớm | `semi_m2`, ngày 5, có tuyến gặp tanker hợp lệ khi đổi tuyến trước tick 29. Ca tiếp tục tốt nhất giữ 15 loại trong ngày, kết thúc với nhiều nhiên liệu hơn và giảm một phần so với tuyến gốc. Đây là điểm bắt đầu cho phép thử đa ngày. |
| Chọn tuyến qua hai ngày | Trên hai fixture solo đã lưu, oracle hai ngày cho `1W/1T/0L` so với chọn theo ngày đầu. Đây là bằng chứng cho phép phân biệt ứng viên cùng độ phủ. Chưa có phép đo trong phòng nhiều đội. |
| Akashi tester và hai máy | Dùng lại replay đã lưu, giữ nguyên tập case và kiểm tra ngân sách từng cặp. Chế độ solo của tester Akashi có thể nhận cặp khác ngân sách. Thử nghiệm hybrid tiếp theo dùng một máy cho tới khi xác minh được kết nối LAN và tính tương đương kết quả worker. |

## Khởi động vòng sau

1. Chọn một checkpoint `semi_m2` ngày 5 hoặc `final_m1` cuối ngày 3. Giữ một holdout riêng, ví dụ `semi_m3` trong kế hoạch ghép cặp đã lưu.
2. Dựng một ứng viên tối thiểu có thể giữ độ phủ hiện tại và thêm phần hoặc cải thiện trạng thái ngày tiếp theo. Kiểm tra strict replay cả ngày sửa lẫn ngày sau, trên cùng trạng thái đầu vào và lịch tanker đã lưu.
3. Khi đã có ứng viên hợp lệ, chạy A/A, A/B và B/A theo ma trận đã lưu, với cùng build, ngân sách, luồng và đội hình. Chỉ dùng thời gian nộp khi có đủ ACK hợp lệ. Một người điều phối giữ khóa cho các phép đo phụ thuộc thời gian. Xem [quy trình phối hợp](../.collab/PROTOCOL.md).

Các fixture VN ở `.bench/vn/`. Dùng `.bench/agy-research/benchmark.lock` cho các trận đo thời gian. Ghi mỗi lượt mới vào thư mục riêng dưới `.bench/`.

## Tra cứu kết quả đã lưu

Kho cùng cấp với checkout là `Procon-2026-research-archive/2026-12-02`. `archive-manifest.json` ghi vị trí cũ và mới. Bên dưới `checkout-research/`, bố cục của các thư mục đã di chuyển giữ theo checkout lúc làm nghiên cứu.

| Tài liệu | Vị trí dưới `checkout-research/` |
| --- | --- |
| Báo cáo tích hợp, benchmark và bản vá đã đóng băng | `.bench/integration-20261202/INTEGRATION_REPORT.md` |
| Nghiệm thu room, điều lệ và kiểm tra holdout | `.bench/procon37-codex-20261202/BAO-CAO.md` |
| Bốn lượt AGY Windows mới nhất | `.bench/procon37-codex-20261202/hybrid-wave/windows-visible/` |
| Báo cáo đánh giá skill Akashi | `.bench/akashi-skill-eval/SO-SANH.md` |
| Thử nghiệm tanker theo lịch cố định | `.bench/akashi-fixed-timeline-20261202/EVIDENCE.md` |
