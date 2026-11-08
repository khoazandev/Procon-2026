# SP1: Tuân thủ luật chính thức và bộ benchmark trên bản đồ thật

**Ngày:** 2026-11-08 · **Cuộc thi:** Procon Việt Nam 2026 (8–11/12/2026, VKU) · **Trạng thái:** chờ duyệt

## 1. Bối cảnh và phạm vi

Bản đánh giá ngày 08/11 tìm ra các lỗi có thể khiến đội **0 điểm**. Client gọi API tự đặt. Định dạng hành động tự chế. Lưới lục giác lệch hàng ngược với luật chính thức. Xăng mặc định 12 và ngân sách 2 giây, trong khi thực tế là 40–100 xăng và 60 giây. Bộ mô phỏng trừ xăng sai thời điểm. Kế hoạch tổng thể gồm 3 dự án con, mỗi dự án có spec và plan riêng:

| Dự án con | Nội dung | Thời gian |
|---|---|---|
| **SP1 (spec này)** | Đúng luật chính thức. Client cho server Việt Nam. Một bộ mô phỏng chuẩn duy nhất. Benchmark trên bản đồ thật | Tuần 1 |
| SP2 | Bộ lập kế hoạch ngày cho cả đội xe, có tính tiếp xăng, dùng khoảng 55 giây/ngày, dự đoán giao thông | Tuần 2 |
| SP3 | Chọn vai trò xe bằng mô phỏng, tính trước cho nhiều ngày, tuning, tổng duyệt | Tuần 3–4 |

**SP1 không cải thiện điểm số.** SP1 đảm bảo (a) mọi kế hoạch gửi đi đều hợp lệ trên server thật, và (b) ta có thước đo đáng tin để SP2 và SP3 tối ưu theo.

## 2. Nguồn chuẩn

Tất cả nằm trong `official/` (xem `official/README.md`). Khi có mâu thuẫn, thứ tự ưu tiên như sau:

1. Hành vi đo được trên server tập luyện Việt Nam (`/api/game/replay`).
2. Đề Procon Việt Nam 2026 (`official/vn/`).
3. Hỏi đáp chính thức Q1–Q62 của Nhật cùng bảng ví dụ ở Q6 (`official/jp/docs/`).

## 3. Các sửa đổi luật (bắt buộc)

| # | Luật đúng | Nguồn | Code hiện tại |
|---|---|---|---|
| R1 | **Hàng chẵn lệch sang phải** (even-r). Hàng y chẵn có láng giềng trên/dưới là (x, y±1) và (x+1, y±1). Hàng lẻ là (x−1, y±1) và (x, y±1) | Q1 | Đang làm odd-r, **ngược** |
| R2 | Hướng: 0 trên-trái, 1 trên-phải, 2 phải, 3 dưới-phải, 4 dưới-trái, 5 trái. Số ≤ −1 nghĩa là chờ \|n\| bước | Q47, openapi, redoc | Đang gửi `{"type":"MOVE","target":cell}` |
| R3 | Mã địa hình trên dây: 0 đồng bằng, 1 đường, 2 núi, 3 ao. Mã trạng thái đường: 0 thông thoáng, 1 đông, 2 tắc | format | Enum nội bộ khác thứ tự, chưa có bảng ánh xạ |
| R4 | Chi phí tính theo ô xuất phát: đồng bằng 2 bước/1 xăng, núi 3/2, đường 1/2/4 bước và 2 xăng, ao không đi được | Q10, Q25, bảng ví dụ | Đúng |
| R5 | **Thứ tự trong một bước:** bước 0 chỉ có pha hành động. Bước 1..N−1 gồm pha cập nhật (trừ xăng → di chuyển → udon → tiếp xăng → đếm giao thông) rồi tới pha hành động. Bước N chỉ có pha cập nhật | Q6 | Gần đúng |
| R6 | **Xăng bị trừ khi xe tới nơi (pha cập nhật), không phải lúc ra lệnh.** Trong lúc di chuyển, xe vẫn đứng ở ô xuất phát, nên vẫn được tiếp xăng tại đó | Q6, Q48, bảng ví dụ | Đang trừ lúc ra lệnh, **sai** |
| R7 | Tổng số bước của kế hoạch phải **đúng bằng** số bước trong ngày, và cuối kế hoạch phải có lệnh chờ. Chỉ một hành động không hợp lệ (vào ao, thiếu xăng, đi ra ngoài bản đồ) là **cả kế hoạch bị loại** và mọi xe đứng yên cả ngày | Q6, Q55, openapi | Validator có nhưng theo ngữ nghĩa cũ |
| R8 | Nhiều xe cùng tới một điểm mà kho không đủ: **xe có chỉ số nhỏ hơn** được lấy trước | Q26 | Chưa có |
| R9 | Xe đứng sẵn trên điểm từ đầu ngày được nhận udon ở bước 1. Chờ tại điểm cũng nhận được udon nếu hôm đó chưa lấy | Q7, Q8 | Chưa có |
| R10 | Giao thông: sau mỗi pha cập nhật, cộng số **xe (cả xe tuần tra lẫn xe tiếp nhiên liệu) đang ở ô đó**, tính cả bước cuối. Trạng thái đường = (tổng của 2 ngày trước) ÷ số đội, so với ngưỡng đông/tắc | Q27, bảng ví dụ, đề | Chỉ đếm số bước dừng |
| R11 | Tham số **đọc từ server**: `fuelLimits`, `daySteps`, `daySeconds`, `players`, các ngưỡng. Không gửi loại xe thì mọi xe là xe tuần tra | format, Q53 | Mặc định 12 xăng, 2 giây, 30 bước |

## 4. Thiết kế

### 4.1 Một bộ mô phỏng chuẩn duy nhất (`core/simulator.py`)

Hiện có ít nhất 4 bộ mô phỏng khác nhau: `SimulationEngine.simulate_day_discrete`, `PreFlightValidator`, `evaluate_team_score`, và phần lặp từng bước trong `MultiTeamSimulationEngine`. Cả 4 sẽ được thay bằng **một hàm**:

```python
simulate_day(game_map, agents, plan, day_steps, road_states, *, strict=True) -> DayResult
# DayResult: valid, error, final agents (cell, fuel), per-agent collected spots,
#            daily chains, udons, road stay counts (cell -> count)
```

- `strict=True` là validator: gặp hành động không hợp lệ đầu tiên thì trả về `valid=False` kèm lý do, đúng như server.
- `MultiTeamSimulationEngine` gọi hàm này cho từng đội trên cùng `road_states`, rồi cộng số đếm giao thông lại.
- Bộ chấm nhanh của Phase 2 (`walk_tour`) giữ nguyên vì là phép xấp xỉ để tìm kiếm. Tuy vậy mọi kế hoạch **trước khi gửi** đều phải qua `simulate_day(strict=True)`.

### 4.2 Lưới lục giác (`core/coordinates.py`)

Đổi sang even-r. Thêm `DIRECTIONS` (0..5 → (dx, dy) theo tính chẵn lẻ của hàng) và `neighbor_in_direction(cell, d)`. Thêm `direction_between(a, b)`. `hex_distance` và `offset_to_cube` đổi công thức cho khớp. Mọi chỗ gọi (23 lần trong solver, tools và visualizer) dùng chung các hàm này, không lặp công thức.

### 4.3 Mã hóa trên dây (`core/wire.py`, file mới, nhỏ)

- `parse_config(json) -> (GameMap, agent_starts, MatchParams)`. Đầu vào là JSON định dạng "trước trận" của đề (`daySteps`, `daySeconds`, `map.cells`, `spots`, `fuelLimits`, `players`, …). Server Việt Nam (`/api/game/config`) và Nhật (`/setting`) dùng chung hàm này.
- `parse_day(json) -> DayState`: vị trí, xăng, loại xe của đội ta và các đội khác, `traffics`, `endsAt`, `day`.
- `encode_plan(plan, game_map) -> list[list[int]]` và `decode_plan(...)`: đổi giữa danh sách MOVE/WAIT nội bộ và mảng số 0..5 / âm. Các lệnh chờ liên tiếp được gộp lại.

### 4.4 Lớp giao tiếp server (`server_api.py`, thay phần mạng của `http_client.py`)

```python
class ServerAPI(Protocol):
    def get_config(self) -> dict
    def submit_kinds(self, kinds: list[int]) -> None
    def get_day(self) -> dict            # current day info
    def submit_plan(self, day: int, actions: list[list[int]]) -> dict
    def get_result(self) -> dict
```

- `VNServer`: dùng `Authorization: Bearer <JWT>` và `?game_id=`. Gọi `/api/game/config`, `/api/game/agent-types`, `/api/game/day`, `/api/game/actions` (hoặc `/practice/actions` khi ở chế độ luyện tập), và `/api/game/result`.
- `JPServer`: dùng `GET /setting`, `POST /agent`, `GET /`, `POST /`, có token. Mục đích là chạy được với server chính thức của Nhật trên máy.
- Giới hạn khoảng 4 request/giây. Lỗi mạng thì thử lại với thời gian chờ tăng dần, nhưng **không bao giờ vượt `endsAt`**.

### 4.5 Vòng lặp trận (`client.py`)

1. `get_config` → chọn loại xe (tạm dùng `fleet_role_allocator`, SP3 sẽ thay) → `submit_kinds`.
2. Mỗi ngày: thăm dò `/day` tới khi sang ngày mới → dựng trạng thái → Phase 1 → `simulate_day(strict)` → **gửi ngay một kế hoạch hợp lệ** (nếu Phase 1 lỗi thì gửi kế hoạch đứng yên cả ngày).
3. Phase 2 chạy tới `endsAt − margin` (margin mặc định 3 giây). Chỉ gửi đè khi bản mới **tốt hơn theo xếp hạng** và đã qua `simulate_day(strict)`.
4. Ghi log mọi request, response và kế hoạch vào `.cache/` để chẩn đoán.

### 4.6 Benchmark (`tools/bench_official.py`)

- Đầu vào gồm 15 bản đồ trong `official/jp/maps/`, 3 bản đồ tham khảo, và bản đồ tự sinh (4.7).
- Mỗi trận chạy **K đội** (mặc định 8): 1 đội dùng solver đang thử, K−1 đội đối thủ dùng chính solver cũ, để tạo giao thông thực tế. Tất cả qua `MultiTeamSimulationEngine` mới.
- Báo cáo cho mỗi bản đồ: Σ chuỗi theo ngày / trần (= số chuỗi × số ngày), tổng số tô, thời gian, số kế hoạch không hợp lệ (phải bằng 0). Kèm **điểm của đội đứng đầu thật** lấy từ `official/jp/results/top_scores.json`.
- Có lệnh so sánh từng cặp với lần chạy trước, dùng lại `tools/bench_paired.py`.
- Ngân sách Phase 2 khi benchmark điều chỉnh được (ví dụ 2 s hoặc 55 s mỗi ngày), để vòng thử nhanh vẫn chạy được.

### 4.7 Bộ sinh bản đồ (`mock_server/map_generator.py`)

Sinh JSON đúng định dạng chính thức với thống kê lấy theo 15 bản đồ thật:

- Kích thước 16/24/32 tương ứng 4/5/7 xe và số điểm bằng chiều rộng W.
- Số chuỗi khoảng 0,6–0,8 lần số điểm. Kho 1..(số xe − 1).
- Đồng bằng, đường, núi, ao mỗi loại khoảng 15–35% và liên thông.
- Số bước mỗi ngày khoảng 2W–3W. Xăng khoảng 1,25 lần số bước ngày 1. Ngưỡng 1/2.

Ngoài ra có tùy chọn sinh dải tham số rộng hơn: W từ 8 đến 32, 4–10 ngày, xăng 1–3 lần. Mục đích là solver không bị khớp riêng với cấu hình Nhật, vì tham số của đề Việt Nam chưa công bố.

### 4.8 Xử lý lỗi

| Tình huống | Hành vi |
|---|---|
| Phase 1 hoặc Phase 2 ném lỗi | Gửi kế hoạch hợp lệ gần nhất, hoặc kế hoạch đứng yên cả ngày |
| `simulate_day(strict)` báo không hợp lệ | Không gửi kế hoạch đó. Ghi log lý do |
| Server trả về không hợp lệ | Ghi log, gửi lại kế hoạch hợp lệ gần nhất nếu còn giờ |
| Mất mạng | Thử lại với thời gian chờ tăng dần cho tới `endsAt − 1s`. Kế hoạch đã gửi trước đó vẫn được giữ |

## 5. Kiểm thử

| Kiểm thử | Mức độ |
|---|---|
| **Tái hiện chính xác bảng ví dụ Q6** (xe tuần tra A–G, xe tiếp nhiên liệu A, 6 bước): vị trí, xăng, udon, số đếm giao thông ở từng pha | Bắt buộc. Đây là test quan trọng nhất |
| Láng giềng even-r và mã hóa hướng → giải mã ngược khớp ở cả hàng chẵn và lẻ | Bắt buộc |
| Đọc được cả 15 bản đồ thật cùng `example_config.json`. Solver hiện tại sinh kế hoạch **hợp lệ** cho mọi ngày của mọi bản đồ | Bắt buộc |
| Validator từ chối đúng: tổng bước sai, vào ao, thiếu xăng, đi ra ngoài bản đồ | Bắt buộc |
| `tools/verify_replay.py`: chơi một trận luyện tập trên server Việt Nam, lấy `/api/game/replay`, so từng bước với `simulate_day` | **Cần tài khoản.** Bắt buộc trước khi xong SP1 |
| Chạy trọn một trận luyện tập trên server Việt Nam, 0 kế hoạch không hợp lệ | **Cần tài khoản** |

Các test cũ gắn với ngữ nghĩa sai (odd-r, xăng 12, trừ xăng lúc ra lệnh, định dạng JSON tự chế) sẽ được **sửa theo luật đúng hoặc xóa**, không giữ để cho qua.

## 6. Tiêu chí hoàn thành

1. Toàn bộ test ở mục 5 đều qua. Hai test cần tài khoản được đánh dấu chờ nếu chưa có tài khoản.
2. `bench_official.py` chạy hết 18 bản đồ với **0 kế hoạch không hợp lệ** và ghi được **số đo gốc** (% trần, so với đội đứng đầu thật). Đây là mốc xuất phát của SP2.
3. Client chạy với server Nhật trên máy (`JPServer`) từ đầu tới cuối trận. Bước này **chỉ làm khi bạn đồng ý chạy file `.exe`**.

## 7. Ngoài phạm vi SP1

Cải thiện thuật toán (SP2): tiếp xăng trong tối ưu, ngân sách 55 giây, dự đoán giao thông. Chọn vai trò bằng mô phỏng và tính trước nhiều ngày (SP3). Viết lại sang C++. Sửa visualizer, trừ chỗ cần đổi sang even-r để khỏi hiển thị sai.

## 8. Rủi ro và giả định

- **Server Việt Nam có thể khác Nhật** ở chi tiết nhỏ, như mã hóa hành động hay trường JSON trả về của `/day`. Cách xử lý: mọi khác biệt chỉ nằm trong `core/wire.py` và `VNServer`, rồi được chốt bằng `verify_replay.py`.
- **Lệch hàng (R1) suy ra từ Q1 của Nhật.** Nếu replay của server Việt Nam cho thấy ngược lại, chỉ cần đổi một hằng số trong `coordinates.py`.
- Đổi sang even-r sẽ làm thay đổi kết quả của mọi benchmark cũ. Đó là chủ đích: số liệu cũ đo trên luật sai.
