# 🍜 TÀI LIỆU ĐẶC TẢ KIẾN TRÚC TOÀN DIỆN & LUẬT BẤT BIẾN PROCON-2026 HEXUDON
> **NAPROCK 18th International Programming Contest (Takamatsu, Kagawa, Japan)**  
> **Cơ sở Lý thuyết, 6 Định luật Bất biến & Kiến trúc Phân tầng Đạt Top 1 Tuyệt đối**

---

## I. BẢN KIỂM ĐỊNH 100% QUY TẮC THI ĐẤU CHÍNH THỨC

Từ việc phân tích chi tiết toàn bộ 7 trang tài liệu chính thức (`Đề thi Procon_Tiếng Việt.pdf`), mọi thuật toán và mô hình AI tham gia bắt buộc phải tuân thủ nghiêm ngặt các tiên đề sau:

### 1. Hệ tọa độ Lục giác (Hexagonal Odd-r Coordinates)
- Lưới kích thước $W \times H$ (từ $8 \times 8$ đến $32 \times 32$).
- Hàng lẻ thụt lề: Các ô $(x, y)$ có $6$ ô lân cận tùy thuộc vào $y \pmod 2$.
- Chuyển đổi sang hệ Cube Coordinates $(q, r, s)$ với $q + r + s = 0$:
  - $q = x - \lfloor (y - (y \& 1)) / 2 \rfloor$
  - $r = y$
  - $s = -q - r$
  - Khoảng cách giữa 2 ô tính trong $O(1)$: $\text{dist}(A, B) = \frac{|q_A - q_B| + |r_A - r_B| + |s_A - s_B|}{2}$.

### 2. Định luật Chi phí Ô Xuất phát (Origin Cell Cost Rule)
- **Cốt lõi**: Chi phí bước đi (`steps`) và chi phí xăng (`fuel`) **hoàn toàn phụ thuộc vào ô mà xe đang rời đi**, KHÔNG PHỤ THUỘC vào ô đích đến:
  - Rời **Đồng bằng (Plain)**: Tốn $2$ steps, $1$ fuel.
  - Rời **Núi (Mountain)**: Tốn $3$ steps, $2$ fuel.
  - Rời **Đường bộ (Road)**: Tốn $1$ step (Mượt) / $2$ steps (Đông đúc) / $4$ steps (Ùn tắc), $2$ fuel.
  - **Ao hồ (Pond)**: Không thể đi vào ($O(1)$ chướng ngại vật tuyệt đối).

### 3. Động lực học Tắc đường Đa Đội (Multi-Team Coupled Traffic)
- **Ngày 1**: Tất cả các đường bộ đều ở trạng thái Mượt (`SMOOTH`).
- **Ngày 2**: Lưu lượng $\text{Traffic}(c, 2) = \frac{\sum_{m=1}^M \text{Stops}(c, \text{Day 1}, m)}{M}$.
- **Ngày $d \ge 3$**: Lưu lượng $\text{Traffic}(c, d) = \frac{\sum_{m=1}^M \left[\text{Stops}(c, d-1, m) + \text{Stops}(c, d-2, m)\right]}{M}$.
- Ngưỡng trạng thái:
  - $\text{Traffic} < \theta_{\text{cong}} \implies \text{SMOOTH}$ ($1$ step, $2$ fuel).
  - $\theta_{\text{cong}} \le \text{Traffic} < \theta_{\text{jam}} \implies \text{CONGESTED}$ ($2$ steps, $2$ fuel).
  - $\text{Traffic} \ge \theta_{\text{jam}} \implies \text{JAM}$ ($4$ steps, $2$ fuel).

### 4. Tính Độc lập của Kho Udon & Hồi phục Mỗi Ngày
- Mỗi quán có trữ lượng tối đa $S_{\text{max}}$ tô Udon thuộc Chuỗi nhượng quyền $k$.
- **Độc lập**: Khi đối thủ ăn Udon tại quán đó, kho Udon của đội ta **vẫn giữ nguyên 100%**.
- **Hồi phục**: Sang ngày mới, toàn bộ kho Udon được bơm đầy lại $S_{\text{max}}$.

### 5. Hạm đội Xe & Tiếp tế Năng lượng Tức thời
- Số lượng xe từ $2$ đến $8$ xe.
- Đội thi được **tự do chỉ định vai trò** (`Xe Tuần Tra` hoặc `Xe Tiếp Tế`) cho từng vị trí xuất phát.
- Xe Tuần Tra có giới hạn bình xăng ($12$ đơn vị). Hết xăng = xe dừng hoạt động.
- Xe Tiếp Tế có vô hạn xăng.
- **Tiếp tế tức thời**: Chỉ cần Xe Tiếp Tế và Xe Tuần Tra đứng cùng một ô tại bất kỳ thời điểm nào, xe tuần tra được nạp đầy $100\%$ bình xăng ngay lập tức mà không tốn lượt.

### 6. Thứ bậc Xếp hạng Từ điển Tuyệt đối (Lexicographical Tie-Breaking)
$$\text{Rank 1} \iff \max(\text{Chains Total}) \to \max(\text{Daily Chains Sum}) \to \max(\text{Total Udons}) \to \min(\text{Response Time})$$

---

## II. KIẾN TRÚC PHÂN TẦNG BẤT BIẾN ĐẠT TOP 1

```
                         ┌────────────────────────────────────────────────────────┐
                         │       BỘ NÃO CHIẾN LƯỢC TOÀN DIỆN APEX GRANDMASTER     │
                         └────────────────────────────────────────────────────────┘
                                                     │
         ┌───────────────────────────────────────────┼───────────────────────────────────────────┐
         ▼                                           ▼                                           ▼
  [TẦNG 1: QUY HOẠCH TOÀN CỤC]               [TẦNG 2: THỊ GIÁC & MCTS]                 [TẦNG 3: KHẮC CHẾ ĐỐI THỦ]
  - Phân rã chuỗi Udon đa ngày               - 12 kênh Tensor không gian               - Gài bẫy kẹt xe Ngày 1
  - MCMF Minimum Cost Network Flow           - Cây Monte Carlo tìm kiếm 5-10 bước      - Phân tán ngẫu nhiên 41%
  - Tiếp tế lướt không dừng (Flying Refuel)  - Dự đoán ý đồ đối thủ người thật         - Ép đối thủ dính bẫy JAM
```

### 1. Phân rã Chuỗi Đa Ngày (Multi-Day Chain Partitioning)
- Chia đều tập chuỗi $K$ cho $D$ ngày thi đấu để đảm bảo $100\%$ chuỗi độc nhất được ghé thăm ít nhất một lần (Chiếm trọn Tiêu chí 1).
- Mỗi ngày chỉ định các xe tuần tra phụ trách phân đoạn chuỗi tương ứng qua thuật toán Bipartite Matching.

### 2. Tiếp tế Lướt Không Gian - Thời Gian (Flying Multi-Fleet Rendezvous)
- Xác định điểm giao nhau không gian - thời gian $(c^*, t^*)$ giữa Xe Tiếp Tế và Xe Tuần Tra.
- Xe tuần tra di chuyển theo lộ trình săn Udon tự nhiên, xe tiếp tế đón đầu tại ô $c^*$ tại bước $t^*$ $\rightarrow$ Nạp đầy bình với $0$ bước chờ đợi.

### 3. Gài bẫy Tắc đường (Traffic Sabotage Engine)
- Nhận diện các cung đường huyết mạch nối khu vực xuất phát của đối thủ với các cụm Udon lớn.
- Dùng Xe Tiếp Tế (vô hạn xăng) dừng chân có tính toán trên các cung đường này ở Ngày 1 để kích hoạt trạng thái `JAM` ở Ngày 2.
- Đối thủ bị giam chân với tốc độ $4$ steps/ô, đội ta đi đường Đồng bằng ($2$ steps/ô) vét sạch tài nguyên.

---

## III. HƯỚNG DẪN HUẤN LUYỆN ALPHAZERO TỰ HỌC

1. **Mã hóa Trạng thái 12 Kênh Tensor**:
   - `C0-C2`: Mặt nạ địa hình (Plain, Mountain, Pond).
   - `C3-C4`: Mạng lưới đường bộ và trạng thái giao thông hiện tại.
   - `C5-C6`: Vị trí các điểm Udon chưa ăn và trữ lượng stock chuẩn hóa.
   - `C7-C9`: Vị trí xe đội ta, xe tiếp tế và % mức xăng còn lại.
   - `C10`: Vị trí toàn bộ xe đối thủ.
   - `C11`: Tiến trình ngày thi đấu ($d / D$).

2. **Hàm Mục Tiêu Tối Thượng (Reward Function)**:
   $$R = 10000 \cdot \Delta(\text{New Chain Total}) + 1000 \cdot \Delta(\text{New Chain Today}) + 50 \cdot \Delta(\text{Udons}) - \text{Steps} - 2 \cdot \text{Fuel}$$

3. **Cơ chế Tự Sửa Lỗi Tự Động (Autonomous Self-Play Loop)**:
   - AI tự sinh bản đồ $32 \times 32$ với các thế đất dị.
   - MCTS tìm kiếm nước đi tối ưu $\pi$ và đánh giá giá trị thế cờ $V(s)$.
   - Cập nhật trọng số mạng nơ-ron qua Gradient Descent trừng phạt sai lầm cạn xăng hoặc kẹt xe mà không cần con người can thiệp.
