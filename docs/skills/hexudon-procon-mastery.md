# HEXUDON Procon Competition Mastery Skill
> Bản sao được lưu trữ trực tiếp trong repository Procon-2026

Nội dung chi tiết được đồng bộ với hệ thống Skill của trợ lý tại `~/.gemini/config/skills/hexudon-procon-mastery/SKILL.md`.

## 1. 6 Định Luật Bất Biến Của HEXUDON
1. **Hệ tọa độ Lục giác Odd-r & Cube**: Khoảng cách $O(1)$ chính xác tuyệt đối.
2. **Quy tắc Chi phí Ô Xuất phát**: Chi phí steps và fuel tính theo ô xe đang rời đi, không tính theo ô đích.
3. **Động lực học Tắc đường Đa Đội**: Đường bị `JAM` tốn 4 steps $\rightarrow$ đi Đồng bằng (2 steps) nhanh gấp đôi và tốn 1 nửa xăng.
4. **Kho Udon Độc lập & Tự Hồi Phục**: Đối thủ ăn không làm mất Udon của ta; sang ngày mới kho tự đầy lại.
5. **Hạm đội Xe & Tiếp tế Năng lượng Tức thời**: Đứng chung ô là nạp đầy 100% bình xăng ngay lập tức.
6. **Thứ bậc Xếp hạng Từ điển**: $\text{Chuỗi Cả Trận} \gg \text{Chuỗi Mỗi Ngày} \gg \text{Số Tô Udon} \gg \text{Thời gian ms}$.

## 2. 4 Vũ Khí Chiến Thuật Apex Grandmaster
1. `Flying Multi-Fleet Rendezvous`: Tiếp tế lướt trên đường di chuyển, 0 bước chờ.
2. `Traffic Sabotage`: Ép đường đối thủ bị tắc ở Ngày 2.
3. `MCMF Global VRP Optimizer`: Quy hoạch mạng dòng tối ưu cực đại lý thuyết.
4. `Tactical Mode Switching`: `PLAN_ALPHA_BLITZ`, `PLAN_BRAVO_SABOTAGE`, `PLAN_CHARLIE_RANGE`.
