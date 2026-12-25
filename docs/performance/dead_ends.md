# Các hướng tối ưu hiệu năng đã thử nhưng không đáng làm

Danh sách gộp mọi hướng tối ưu đã **đo** và bị loại, từ 2026-06 đến 2026-10-04, kèm con số
và nguồn; bổ sung thí nghiệm cloud ngày 2026-10-27. Mục đích là không đề xuất và đo lại cùng một ý tưởng ở các vòng sau.

Quy tắc:

- Chỉ đề xuất lại một hướng ở đây khi có bằng chứng **mới**, tức là profile cho thấy chi
  phí đã dịch chuyển so với lúc đo.
- Khi một hướng mới bị loại, thêm một dòng kèm con số đo và nguồn.
- Mọi số liệu là đo, không phải ước lượng, trừ khi ghi rõ.

## Bối cảnh: hồ sơ chi phí phẳng

Đo trên corpus Roblox (xem [v3_engine.md](../v3_engine.md) §2–§3 và §7):

- Không có điểm nóng: pha SSA theo hàm chiếm ~40–45%, ~40–50 pass cấp chunk chiếm ~55–60%.
  Không pha nào vượt ~12%.
- Một lượt duyệt toàn cây tốn ~30 ms trên corpus (~6 ns/nút), đã sát giới hạn của cây
  `Box` + visitor. Phần chunk xấp xỉ bằng số lượt duyệt × 30 ms.
- ~17% thời gian pass chunk là lượt chạy không đổi gì. Phần lớn chi phí đó là census
  toàn cây trước khi biết không có gì để làm, nên không gác rẻ được.
- Chi phí nằm ở **lượng việc** của thuật toán, không ở cấu trúc dữ liệu. Vì vậy các thay
  đổi biểu diễn bên dưới đều chỉ cho vài phần trăm hoặc không gì cả.

Đo lại trên `v3-new-arch` (`43691a8`, 2026-12-17, lấy mẫu ngăn xếp, 1 luồng): hồ sơ vẫn phẳng.
Băm 12,8%, cấp phát và giải phóng ~10%, khóa 5%, refcount 5%; bỏ hết cả bốn cũng chỉ được ~1,5x.
Pha theo hàm chiếm 31%, de-inliner 23% trên bộ bench và 7% trên bộ public. So với V3 `7378e6a`:
1,31x (bench, 1 luồng), ~1,4x (bench, 8 luồng), 1,11x (public, 1 luồng).

Đo lại bản release `7eb43ca` (2026-12-18, 1 luồng, trong bộ nhớ, so với V3 `7378e6a`): 1,52x trên
public `-O2`, 2,20x trên bench `-O2`, 1,72x trên cả 1.341 input. Hồ sơ vẫn phẳng: đặt tên 15%, lõi
mới 17%, formatter 6%, khôi phục lời gọi 5%, phần còn lại chia cho khoảng 85 pass. Muốn 3x phải viết
lại nửa sau (đặt tên và các pass AST) vào lõi mới.

## 1. Biểu diễn dữ liệu và bộ nhớ

| Hướng | Kết quả đo | Nguồn |
|---|---|---|
| Locality của AST: sao chép cây cho liền mạch, IR dạng arena | 0% | [v3_engine.md](../v3_engine.md) §3 |
| Arena bump cho mỗi lần decompile (giải phóng là no-op) | 3–7%; rủi ro đối tượng thoát arena (thread-local, bộ đệm rayon/std) | v3_engine.md §7 |
| Khóa/atomic của `RcLocal`: thay `Mutex<Local>` bằng ô không đồng bộ | ~1% | v3_engine.md §3 |
| `get_mut` trước `entry(local.clone())` để tránh refcount atomic | 0% | v3_engine.md §7 |
| Allocator khác ngoài mimalloc (mimalloc v2/v3/direct TLS) | ±0%. mimalloc so với allocator hệ thống là ~1,5x và được giữ; jemalloc không hỗ trợ MSVC | v3_engine.md §3 |
| Thay mọi bảng băm bằng mảng | ~10%, chỉ trong pha đổi tên SSA; giữ làm hạ tầng | v3_engine.md §7 |
| Compact `RValue` (enum nhỏ hơn) | Thời gian chậm hơn 1,30% | [2026-09-27-followup.md](2026-09-27-followup.md), mục Compact RValue |
| Early SSA sealing | Loại: đổi output và xung đột với guard provenance | 2026-09-27-followup.md, mục Early SSA sealing |
| Allocator riêng: free list theo lớp kích thước, thread-local, inline được, đặt trước mimalloc | 1 luồng 15,8 → 17,0 s và 16,4 → 16,8 s; script lớn nhất chậm hơn ~30% | corpus 3.401 script công khai, 2026-11-30 |
| Gọi `mi_malloc` thẳng cho kiểu căn 8/16 byte, thay vì luôn qua `mi_malloc_aligned` của crate `mimalloc` | 1 luồng: −1,8% trên 202 file bench (12/12 cặp nhanh hơn), −0,7% trên 171 file public. Không nhận: thêm một `GlobalAlloc` tự viết bằng `unsafe` cho mức lợi này | nhánh `v3-new-arch`, 2026-12-17 |
| Refcount và khóa không atomic ở mọi nơi (bản vá `triomphe`, `parking_lot`), cận trên | ~6% (15,6 → 14,7 s); cùng allocator riêng không thêm gì | như trên |
| Chuyển sang compact IR sớm (W13) | Loại trước khi làm: số đo giảm statement lấy ở giai đoạn sau, không áp dụng được | 2026-09-27-followup.md, W13 |
| Băm local theo phạm vi / thêm finalizer (W14) | Chỉ có mô hình đếm thao tác, không đo được speedup | 2026-09-27-followup.md, W14 |

## 2. Thuật toán và pass

| Hướng | Kết quả đo | Nguồn |
|---|---|---|
| Chỉ giữ local bị capture trong `stable_captured` của inline_temps | 0%: chi phí nằm ở lượt duyệt, không ở insert | v3_engine.md §7 |
| Cờ "cả chunk không có goto" cho inline_temps | Lợi ~45 ms, tốn ~60 ms để tính | v3_engine.md §7 |
| Bỏ lượt quét "không đổi" cuối của SSA inliner (~0,35 s) | Không chứng minh được giữ nguyên output: census mới có thể mở cơ hội inline mới | v3_engine.md §7 |
| Tránh clone entry | 0% | nhánh `v3-engine` |
| Tính lại dominator trong vòng lặp của `decompile_function` | Chỉ ~2%. Tính một lần thì không an toàn vì đồ thị thay đổi | nghiên cứu độ trễ một script, 2026-06 |
| Index `last_occ` của deinline dựng sẵn từ đầu | Chậm hơn: dựng 9.717 bảng mỗi script. Phải dựng lazy (10–23 lần, <1 ms) | nghiên cứu độ trễ một script, 2026-06 |
| Bỏ pass, chấp nhận output thay đổi (ablation từng pass) | Chỉ `inline_single_use_temps` riêng là thừa (~3%); không merge | v3_engine.md §9 |
| Index theo key cho việc gộp field vào constructor ở tầng SSA (`cfg/src/ssa/inline.rs`) | Không đo được lợi ích: template DUPTABLE tối đa 32 key, các workload table chạy cả pipeline không đổi; lại trùng logic với `PlaceholderEntries` | review PR #6, 2026-10-04 |
| Deinline, lượt vào pha gán: bỏ qua matcher thường ở mọi chỗ mà lượt trước (không đổi gì) đã thử và không thấy site | Sai output (2 file, `HitboxFunctions`): trong cùng lượt, một store được dựng lại ở khối con làm đổi cửa sổ của khối cha, nên matcher thường của cha lại khớp. Chỉ bỏ qua được khi chưa có splice nào trong khối hay khối con của nó, và pattern không chứa closure (`Rescan`) | m2a-perf, 2026-10-09 |
| Deinline: giới hạn khoảng cách tới dòng của helper (8 câu) trong `LineFilter`, ngoài phần chứng minh được | 0%: dải dòng của helper quá rộng để loại thêm vị trí nào | corpus 3.401 script công khai, 2026-11-30 |
| Deinline: gác cửa sổ của target có thể specialize bằng câu đầu của pattern thường | Không hợp lệ, không đo: specialization thay tham số rồi `reduce()` gập biểu thức (`x = p + 1` với `p = 2` thành `x = 3`), nên câu đầu không unify với pattern thường vẫn có thể khớp. Gác câu đầu (`head_refused`) chỉ dùng cho target không specialize được | m2a-perf, 2026-10-09 |

### Nhánh `v3-new-arch`, 18/12/2026

Đo bằng chu kỳ CPU của một luồng trên 169 file public và 210 file bench ở `-O2`, trong bộ nhớ, so với V3 `7378e6a`.

| Hướng | Kết quả đo |
|---|---|
| Bỏ 12 pass không đổi output nào trong 1.341 input (`expr_deinline`, `rehoist_constants`, `rebalance_expressions`, ...) | 0,9–1,0% |
| Bỏ thêm 11 pass chỉ đổi 1–7 output (`inline_single_use_temps`, `copy_cleanup`, ...) | 4,0% public, 6,9% bench; không nhận, vì input `-g0` và hàm quá 200 biến vẫn cần chúng |
| `decompile-folder`: đọc, dịch và ghi chồng lên nhau thay vì đọc hết trước | 0%: Windows tạo và mở file gần như lần lượt từng file. Riêng tạo 1.340 file đã mất ~0,17–0,20 s, đọc ~0,06 s, trong 0,40 s của cả lượt chạy 24 luồng |
| Nới giới hạn 160 biến cùng lúc để hàm 21.614 lệnh của `typeset` đi qua lõi mới | 0% |
| Khôi phục lời gọi: sửa phép đoán tại chỗ thay vì chạy lại từ đầu | 0% |
| Khôi phục lời gọi: giữ lệnh đã giải mã của hàm gọi | 0% (giữ của hàm được gọi thì lợi 7% ở file có nhiều phép đoán, đã nhận) |
| Khôi phục lời gọi: dừng sớm khi hàm gọi thiếu một lệnh mà hàm được gọi luôn làm | Bớt 4% số phép đoán, 0% thời gian |
| `RcLocal` một luồng (`Rc`, không khóa) thay cho `triomphe` + `parking_lot` | 1–2% |
| PGO (`llvm-tools`) | 2–3% |

### File của `decompile-folder` trên Windows, 24/12/2026

Đo trên NTFS với Defender bật, 24 nhân, 1.458 đến 5.012 script; các cách làm chạy xen kẽ nhau trên từng file hoặc từng lượt.

| Hướng | Kết quả đo |
|---|---|
| Hơn 8 luồng ghi | 0%: tạo, ghi và đóng một file mất ~95 µs trên một luồng, 60–90 µs mỗi file với 4 đến 48 luồng |
| Tạo file theo handle của thư mục (`NtCreateFile`) thay vì theo đường dẫn | 0% |
| Báo trước kích thước, thuộc tính `temporary` hoặc `not indexed`, đuôi khác, `FILE_FLAG_SEQUENTIAL_SCAN`, không chia sẻ | 0% |
| Đọc với kích thước đã biết, bằng một lời gọi | 3 µs trong 35–60 µs của mỗi file, khoảng 0,1% của cả lượt. Không hỏi kích thước nữa (`std::fs::read` hỏi trước) thì bớt 3% chu kỳ của lượt hai trên 46.504 script (đã nhận) |
| Luôn mở file cũ trước, chỉ tạo mới khi không có | Chậm hơn 100 µs mỗi file mới. File đã có thì nhanh hơn 40 µs trong 125 µs, nên file sau bắt đầu bằng cách đã đúng với file trước (đã nhận) |
| Tạo file với `FILE_DELETE_ON_CLOSE`, ghi xong mới gỡ, để lượt bị giết không để lại file rỗng | Lượt chạy nhanh hơn 100 ms, nhưng Defender dời việc quét sang lần đọc đầu tiên: đọc 1.500 file mất 489 ms thay vì 104 ms. Ghi qua handle thứ hai thì tránh được, nhưng mỗi file đắt thêm khoảng một nửa |
| Đánh dấu xóa ngay sau khi tạo, ghi xong thì gỡ | Không tốn gì và không giúp gì: lượt bị giết gần như luôn dừng bên trong lời gọi tạo file |
| Dịch ngay khi file đầu tiên được đọc xong | Không nhanh hơn, bản thử chậm hơn khoảng 20%: đọc và ghi cùng chờ một hệ thống |
| Tạo thư mục theo từng tầng, song song | Chậm hơn tuần tự khi máy bận, vì tầng nào cũng chờ luồng chậm nhất. Mỗi thư mục cha là một task thì nhanh gấp 2–3 lần (đã nhận) |
| Đóng handle thư mục song song; dựng pool trong lúc liệt kê | 0%. Với 8.367 thư mục thì đóng song song đáng làm: 57 ms còn 6 ms (đã nhận) |
| `MIMALLOC_PURGE_DELAY=-1`, `MIMALLOC_ARENA_EAGER_COMMIT=1` | 0% |

### Một dump 46.504 script trên Windows, 25/12/2026

24 nhân, Defender bật, máy đang bận việc khác; các bản chạy xen kẽ nhau. Lượt đầu, vào thư mục rỗng: Defender dùng 223–231 s CPU cho các source mới (2–7 ms mỗi file), cả chương trình 29 s. Vì vậy 24 nhân không thể xong dưới khoảng 10,5 s, dù ghi cách nào. Lượt hai, source đã có sẵn: 18 s CPU, gần một nửa là mở file.

| Hướng | Kết quả đo |
|---|---|
| Từ 1 đến 24 luồng ghi | Có Defender: như nhau, 187–230 µs mỗi file, vì thời gian là CPU của nó chia cho số nhân. Không có: 8 đến 16 luồng như nhau (46 µs), 4 và 24 luồng chậm hơn |
| Mỗi lúc một luồng trong một thư mục, thay vì lẫn lộn | Defender bớt 3% CPU; không có Defender thì 3,9 s còn 2,8 s (đã nhận) |
| Đọc file theo thứ tự, mỗi luồng rảnh lấy file kế tiếp | 870 ms thay vì 196 ms: hai luồng mở hai file cạnh nhau thì chờ nhau |
| Nhiều luồng trong một thư mục có 11.626 file | 0%: hệ thống mở lần lượt từng file, 1 luồng và 24 luồng cùng 460 ms, nhưng 24 luồng tốn gấp 2,7 lần CPU |
| Mở file bằng số của nó (`OpenFileById`), không đụng tới thư mục | Chậm gấp 1,8 lần |
| Đuôi, kích thước hay kiểu nội dung khác | Defender quét mọi nội dung mới; chỉ nội dung nó vừa thấy mới không tốn gì |
| Tiến trình có ưu tiên cao | 0% ở lượt đầu |
| `MIMALLOC_PURGE_DELAY=0` | Bớt 30% bộ nhớ đang dùng, chậm hơn 23% |
| `MIMALLOC_PAGE_COMMIT_ON_DEMAND` | 0% thời gian; bộ nhớ đã commit 2,1 GB còn 1,1 GB (đã nhận) |

### Public V2.7, 27/10/2026: chia sẻ thêm một lượt decode source lines

Thử truyền Vec source lines từ prototype setup sang Lifter để tránh decode hai lần cho M6. Output byte-identical trên 513 input public. Release A/B cùng nightly-2026-06-15, ghim CPU, cache artifact tắt; benchmark_v2.py dùng output directory ấm, 25 sample xen kẽ mỗi bên: 1 worker median 0,669725 → 0,682328 s (+1,88%), 4 workers 0,199420 → 0,197583 s (-0,92%). Lượt thăm dò 7 sample cũng không có lợi ở một luồng. Không giữ thay đổi vì không cải thiện mục tiêu một luồng; không dùng việc giảm số lần decode làm bằng chứng speedup. Raw reports, source patch và binary ở `/workspace/work/v27/lines-repeat-t{1,4}.json`, `lines-rejected.patch`, `luau-lifter-lines`; không có private dump/Windows timing claim.

### Public V2.7, 27/10/2026: ASCII buffer cho naming

Thử chuyển shared lower-camel và hai sanitizer từ Vec<char> sang Vec<u8>, dùng String::from_utf8 để giữ buffer. 1.161 AST tests đạt; mọi public output byte-identical. So với candidate chỉ có cache formatter, 7 sample A/B cho median 1t -0,5%, 4t -1,1%; 51 sample xen kẽ ghim CPU cho median 1t 0,778117 → 0,770349 s (-1,0%), 4t 0,218694 → 0,218607 s (gần 0%). Nhưng median paired ratios 1,0103/1,0012, chỉ 25/51 và 22/51 cặp nhanh hơn; RSS median không giảm. Loại vì chưa chứng minh lợi ích end-to-end ổn định, không dùng bớt allocation lý thuyết làm speedup. Evidence: `/workspace/work/v27/ascii-naming-candidate.patch`, `luau-lifter-ascii-naming`, `ascii-naming-{measure,confirm-t1.json,confirm-t4.json}`; không có private workload claim.

### Public V2.7, 27/10/2026: scoped candidate index

Port riêng bộ lọc head từ `origin/feat/deinline-next` (`e0b2f3c`), không lấy refactor/recovery khác. Bitset theo thứ tự priority chỉ bỏ attempt đã bị gate kind/name hiện hữu từ chối trước search fuel; rivals và thứ tự đầy đủ vẫn giữ. 154 deinline tests đạt, gồm bảy test index đối chiếu predicate độc lập. 513 outputs public byte-identical ở mọi mẫu. Profile riêng cho thấy index chỉ được dựng 18 lần/291 target entries trên 3/513 inputs.

7 mẫu ordinary release: 1t -0,6%, 4t +1,1%. 51 mẫu xen kẽ, ghim CPU: 1t median 0,765077 → 0,762502 s (-0,34%), 4t 0,220181 → 0,220367 s (+0,08%); paired medians 1,0113/0,9992, thắng 21/51 và 27/51 cặp. RSS không giảm. Loại vì không cải thiện end-to-end trên workload public khả dụng; không suy lợi ích từ synthetic distinct-anchor workload của nhánh gốc. Không chạy full 33 gates cho code bị loại. Binary `8dc5032cb3d7d1d4b3bef83d2101143d18eea5638da67ca2b5f243753ee3c979`, patch/module, profile và reports được lưu tại `/workspace/work/v27/scoped-candidates-*`; source khôi phục byte-for-byte về `ba776bd`.

### Public V2.7, 28/10/2026: import-only census và expression helper shape

Thử một cấp census chỉ thu globals/environment cho `fold_import_callees`, cùng traversal/refusal bounds như full census; expression helper admission dùng shape-only census hiện hữu. 1.166 AST tests đạt, gồm differential facts và budget boundaries. 513 public outputs giữ từng byte qua mọi sample. Lượt thăm dò 7 samples cho 1t -4,8%, 4t -5,4%, nhưng xác nhận 51 samples xen kẽ ghim CPU chỉ cho median 1t 0,729905 → 0,729122 s (-0,11%), 4t 0,210078 → 0,209108 s (-0,46%). Paired medians 0,98398/0,99744, thắng 30/51 và 28/51 cặp; RSS không giảm đáng kể. Loại vì không có lợi ích end-to-end ổn định đủ để giữ thêm cấp facts; không lấy lượt thăm dò làm kết quả cuối. Không chạy full 33 gates cho code bị loại. Patch, binary và toàn bộ sample nằm tại `/workspace/work/v27/census-facts-{rejected.patch,r7-t1.json,r7-t4.json,r51-t1.json,r51-t4.json}`, binary SHA256 `679cc599dd71d6374748c2fc3d98690d6482516e35e4d0cb7e68673514ce7645`. Source ba file khôi phục byte-for-byte về `d3e64a2`. Không có private/Windows timing claim.

### Public V2.7, 28/10/2026: lọc SSA producer trước proof di chuyển

Từ CPU profile tại `d3e64a2`, thử kiểm tra destination có thuộc eligibility snapshot của consumer trước các proof depth/capture/handle. Không bỏ statement barriers, iterator-pack path hoặc đổi thứ tự producer. 39 inliner tests đạt, gồm differential từng sweep/origins/events và controls với 32 producer không liên quan, callback barriers, pack 2/3 slots. Mọi 513 output public giữ từng byte. Thăm dò 7 samples: 1t -1,1%, 4t +3,9%. Xác nhận 51 samples xen kẽ ghim CPU: median 1t 0,776666 → 0,780553 s (+0,50%), 4t 0,218285 → 0,218774 s (+0,22%); paired medians 0,99907/0,99761, thắng 26/51 và 27/51. Loại vì không có lợi ích end-to-end; không chạy full 33 gates cho code bị loại. Evidence tại `/workspace/work/v27/ssa-relevance-*`, binary SHA256 `58d2d8328f4ed092074abc91673ade5a12e1227f5a6ca2777a7c31695d602ea6`; source khôi phục byte-for-byte về `d3e64a2`. Không có private/Windows timing claim.

### Public V2.7, 28/10/2026: bỏ alias scan khi captured-cell map rỗng

Thử chuẩn hóa `Some(empty)` thành `None` tại shared `remove_unnecessary_params`, tránh duyệt/resolving mọi incoming alias chỉ để hỏi một map rỗng. 16 construct tests đạt, trong đó differential mới mở rộng thành 45 tổ hợp no-map/empty/grouped captures, duplicate/raw aliases/self edges; schema failure boundary và local-map order giữ nguyên. Mọi 513 public outputs byte-identical.

So với `b798e5b`, thăm dò 7 samples: 1t +5,8%, 4t -0,7%. Xác nhận 51 samples xen kẽ ghim CPU: median 1t 0,725481 → 0,718761 (-0,9%), 4t 0,220796 → 0,220015 (-0,4%); paired medians 1,00183/0,99576, thắng 24/51 và 28/51. [CPU-time diagnostic](../v2_7/checkpoint_cpu_time.md), thêm 25 samples cùng binary, cho paired CPU ratios 1,00640/0,99280, thắng 11/25 và 17/25; intervals vẫn chứa 1. Loại vì không xác nhận lợi ích end-to-end, nhất là mục tiêu một worker; không lấy bỏ một lượt quét làm speedup. Không chạy full 33 gates cho code bị loại. Patch, binary `73145408e16e1e2c17bdbb059217927827f7bccca05d491b0ab47debfbcb58cf`, logs và raw samples tại `/workspace/work/v27/empty-cells-*`, cùng `ssa-cpu-*`. Source khôi phục byte-for-byte và binary thông thường phục hồi về `b798e5b`; không có private/Windows timing claim.

## 3. Build và toolchain

| Hướng | Kết quả đo | Nguồn |
|---|---|---|
| `codegen-units=1`, `target-cpu=v3/native`, thin LTO, `debug=false` | <3%, trong nhiễu | nghiên cứu độ trễ một script, 2026-06 |
| PGO | W7: 5,11% / 3,48%, dưới ngưỡng 10% đặt trước. Đo lại: 0–2%, kể cả khi train trên chính bộ đo | 2026-09-27-followup.md W7; v3_engine.md §9 |
| PGO trên Xeon E5-2680 v4 (front-end yếu hơn máy đo cũ), train trên chính corpus | 0–2%: 13,92/13,68/13,67 s → 13,69/13,53/13,98 s | corpus 3.401 script công khai, 2026-11-30 |
| `panic = "abort"` | Cấm: mỗi hàm được cô lập bằng `catch_unwind` | `luau-lifter/src/lib.rs` |
| Binaryen cho worker wasm | 2,5–3% ở các lượt lặp, chậm hơn ở lượt đầu; giữ `--no-opt` | 2026-09-27-followup.md, mục Worker |

## 4. Cache và song song

| Hướng | Kết quả đo | Nguồn |
|---|---|---|
| Cache theo hàm (proto) | 12,5% proto nhưng chỉ 4,1% số lệnh trùng giữa các script; trung vị mỗi file 0%. Cache nguyên file (đã có) mới có ích | v3_engine.md §9 |
| Song song theo closure trong pipeline AST | Không làm được: `name_locals` cần tập tên dành trước của cả chương trình | nghiên cứu độ trễ một script, 2026-06 |
| Worker rảnh giúp hàm của script đang chạy (`rayon::yield_now`) trước khi nhận script mới | 56 luồng chậm hơn ~12% (0,77 → 0,87 s): script đang chờ `join` lại đi làm hộ script khác, đuôi tuần tự của nó trễ theo | corpus 3.401 script công khai, 2026-11-30 |
| Gom payload trùng (đọc + băm trước mọi input) cả khi cache đã có dữ liệu | Cache ấm chậm hơn ~3% (median 0,630 → 0,648 s, 24 luồng). Chỉ gom khi không có cache hoặc cache rỗng; cache lạnh nhờ vậy nhanh hơn ~8% | PR #6, 2026-10-04 |

## 5. Ghi file

| Hướng | Kết quả đo | Nguồn |
|---|---|---|
| Xóa rồi tạo lại mọi file output (chống ghi xuyên symlink/hard link) | Chậm hơn 24% khi ghi đè một cây output có sẵn trên Windows (0,91 → 1,13 s, 24 luồng). Thay bằng `create_new`; file đã có mà không bị alias thì truncate tại chỗ, bằng tốc độ cũ | commit `9d39a89` |
| Bỏ fsync từng file ở chế độ analysis (`--emit-upvalue-analysis`) | 1 luồng 31,8 → 25,1 s nhưng 24 luồng không đổi: nút thắt là metadata hệ thống file (temp + rename từng file) | v3_engine.md §9 |

### Lõi mới của V3 (nhánh `v3-official`), 24/12/2026

Đo trên 1.500 script game (11.284 hàm, 493.000 thao tác), một luồng, trong bộ nhớ, triệu chu kỳ, ít nhất của
nhiều lượt xen kẽ; bản release cần 714. Chi phí theo thao tác lấy từ chạy từng lệnh một nên không phụ thuộc tải của máy.

| Hướng | Kết quả đo |
|---|---|
| Arena, hay bất kỳ cách cấp phát nào khác | 0%: allocator rẻ nhất có thể (một luồng, danh sách theo cỡ, không kiểm tra gì) cho 752, mimalloc 748. Cả danh sách chỉ có 186.000 lần cấp phát |
| Bỏ kiểm tra biên của **mọi** phép truy cập mảng (sửa mã trung gian) | -5% cho toàn bộ, nên không chỗ riêng lẻ nào đáng dùng `unsafe` |
| Bỏ các luật gần như không bao giờ chạy | <3% là cận trên: mọi dòng quyết định một nhánh chạy tối đa 10 lần trên 46.491 script tốn 78 trong 2.816 chu kỳ mỗi thao tác, kể cả các `match` mà nhánh thường gặp cũng cần |
| Bỏ 11 luật chỉ làm đẹp cùng lúc (tên học từ mã nguồn mở, tên qua lời gọi, chuỗi điều kiện xuống dòng, ...) | -3,2%, mà 6.321 trong 9.000 script đổi output. Không có luật nào đáng bỏ |
| Không khôi phục lời gọi (`--no-deinline`) | Chậm hơn 13%: nhiều mã phải lập kế hoạch và in hơn |
| Có PGO: thêm hot-cold-split, ext-tsp, ít inline ở chỗ nóng, không unroll, không đổi cmov thành nhánh, sắp hàm bằng lld | 0% (trong nhiễu ±1,5%) |
| Gộp script trùng trong một lượt | Đã có. Phần còn lại (cùng nội dung, khác tên) là 2,3% số byte |
| Chạy từng **pass** qua 8 đến 32 hàm một lượt thay vì từng hàm qua mọi pass | 1–3% ở khâu quyết định, 0,7–1,4% cho cả lõi: mã nằm ngoài cache giảm 87% nhưng gần như không tốn gì, còn số lần đoán nhánh sai (39 mỗi thao tác) không giảm. Từ 64 hàm trở lên thì chậm hơn. Làm ở mức **khâu** thì đơn giản hơn nhiều và đã nhận (vòng 25/12) |

Vòng tốc độ 25/12/2026, cùng danh sách và cách đếm. Từ đây mỗi phía được liên kết năm lần với thứ tự hàm khác nhau rồi lấy
trung bình: hai bản khác nhau một dòng cũng lệch ±0,5% cho cả lõi và ±2% ở một khâu nhỏ, chỉ vì mã nằm ở chỗ khác.

| Hướng | Kết quả đo |
|---|---|
| Kiểm tra các toán hạng của một biểu thức theo một dãy, không đệ quy (82% biểu thức là một dãy như vậy) | khâu check -1,8%, cả lõi -0,17%: chi phí không nằm ở lời gọi hàm |
| Thu nhỏ `Op` (56 byte) và `Value` (36 byte) | Làm chúng **lớn thêm** 32 byte chỉ tốn 0,6% và 0,5%, nên thu nhỏ được dưới 0,4% |
| `Op` vừa một dòng cache (64 byte), rồi thêm cả từ đầu tiên của nó vào chỗ trống | -0,6% và -0,2% ở hai lần đo; có thêm từ thì -0,2%: khâu ssa tốn thêm gần bằng phần các khâu sau bớt được |
| `Operands::sort` không có nhánh nào cho trường hợp thường gặp | khâu decide +1,5% |
| Các chỗ còn lại mà một giá trị vừa ghi từng phần đã được đọc cả khối (kết quả của `gather`, `Taken`), mỗi chỗ dưới 0,1% | -0,1% cộng lại |
| Giữ các danh sách của chunk và `Facts` cho script sau: bớt 40.000 trong 216.000 lần cấp phát | 0% |
| Dấu của mã băm trong bảng từ vựng, mỗi từ một dòng cache, nửa số ô; rồi một bảng không va chạm, 4,5 KB thay cho 16 KB, một lần tra | khâu names -0,2% cả hai lần: chờ là chờ chính các byte của chuỗi trong bytecode, không phải chờ bảng |
| `#[inline(never)]` cho mọi pass; `opt-level=2`; ngưỡng inline 100 và 600 | +1,1%; 0%; +1,7%; -0,5% mà chương trình lớn hơn 13% |
| Cả lượt đi của `decide/order.rs` trong một vòng lặp: lời gọi, bảng, mục của bảng, câu lệnh và lệnh nhảy cũng đi đường tắt | khâu decide -0,4%, cả lõi -0,08%: sáu lời gọi lồng nhau của một bước gần như không tốn gì, đoán sai bước kế tiếp mới tốn |
| Mimalloc 2.x; `win_direct_tls` của 3.x | -0,1%; -0,3% (trong nhiễu) |
| Bản PGO: `-pgso=false` để mã nguội không bị tối ưu theo kích thước; inline mã nguội như mã khác; `-profile-summary-cutoff-hot=999900` | +0,5% và lớn hơn 6%; +0,7%; riêng việc build đã quá 12 phút |
| Bản PGO cho `target-cpu=x86-64-v2` và `x86-64-v3` | +0,3%; +0,2% |
| Bỏ các lần chép 72 byte của `Part` (`decide/flow/group.rs`), bản PGO chép bằng `rep movs`, 16 chu kỳ mỗi lần | 0,0%: các lệnh khác chạy trong lúc chờ |

Mô hình đoán nhánh dựng từ chạy từng lệnh không khớp với máy thật (Core Ultra 9 285K): những chỗ nó cho là tệ nhất, các
lệnh nhảy theo opcode, được đoán đúng; bỏ những nhánh nó chỉ ra không làm nhanh hơn. Muốn biết một chỗ có đáng sửa không thì
lấy mẫu trên bản release có ký hiệu, và cả trên bản PGO: ở đó vòng lặp nào ít chạy khi train thì không được vector hóa, và một
lựa chọn không nhánh có thể lại thành nhánh.

PGO nay có ích: -4% (768 → 737 triệu chu kỳ, 198 → 190 ms; hai bản giống hệt nhau lệch 0,4%) với toolchain đã ghim, -5% với
1.99.1. Train chỉ trên các fixture trong repo; output giống từng byte trên cả 46.491 script. Chương trình lớn hơn (5,8 → 8,2 MB), build lâu gấp
đôi. `release.yaml` dùng `scripts/pgo_build.py`. Phép đo trước đó ra gần 0% có thể vì profile không khớp: tên hàm trong profile chứa
hash của feature và package, và một profile của bản build khác bị bỏ qua mà không báo gì.

## 6. Bẫy khi đo

- **Chỉ so hai binary build cùng cấu hình.** Bản build incremental so với bản build
  thường trông như chậm đều ~5% ở *mọi* pass, kể cả pass không đổi code. Build lại cùng
  cấu hình thì hai bên bằng nhau (2026-10-04).
- **Máy nhiễu.** Đo một luồng không ghim nhân dao động ±50%, và tốc độ máy trôi trong
  ngày (cùng một binary: 8,07 s rồi 4,33 s). Chỉ tin phép đo xen kẽ, ghim nhân P (công cụ
  ở [v3_engine.md](../v3_engine.md) §6).
- **Chọn đúng mốc so sánh.** Con số "1,49x" của V3 là so với một bản v2.2 local vốn chậm
  hơn release. So với release v2.1.1: 1,31x (1 luồng), 1,14x (24 luồng).
- **Ước lượng theo kiến trúc thường hứa quá.** [v2_5_engine_research.md](v2_5_engine_research.md)
  dự báo 2,5x–4x; thực đo của engine V3 là 1,31x so với release. Chỉ báo số đo.

## Hướng còn mở (cần quyết định, chưa bị loại)

Các hướng này chưa được đo là vô ích. Chúng phá ràng buộc output giống hệt từng byte,
hoặc đang được để sau:

- Gộp pass, hoặc IR mới cho phần chunk. Output có thể đổi nên cần gate chất lượng thay cho
  so byte ([v3_engine.md](../v3_engine.md) §8).
- Cache nguyên script trên web server, cho các thư viện bị bundle lặp giữa các game (§8).
- Chế độ analysis: publish cả cây output một lần (staging rồi đổi tên thư mục), kiểm tra gốc
  `scripts` một lần mỗi lần chạy (§9).
