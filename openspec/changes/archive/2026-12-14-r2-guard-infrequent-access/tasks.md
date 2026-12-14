## 1. Guard

- [x] 1.1 Add tests to `scripts/r2-cost-guard/test_r2_cost_guard.py`: a usage with Standard and Infrequent Access rows (a zero-byte row included), retrieval, and one error that names unknown storage classes and operation types; verify that they fail before the change
- [x] 1.2 Add the price table for each storage class, the storage class of the operations, and the retrieval to `scripts/r2-cost-guard/r2_cost_guard.py`; verify with `python3 -I scripts/r2-cost-guard/test_r2_cost_guard.py` and the fixture dry run `python3 -I scripts/r2-cost-guard/r2_cost_guard.py --fixtures scripts/r2-cost-guard/fixtures`
- [x] 1.3 Charge the `responseObjectSize` of each `CopyObject` and `UploadPartCopy` row as Infrequent Access retrieval, whatever the storage class of the row; add a test with a `Standard` copy row that fails before the change
