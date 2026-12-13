public interface CompiledKernel {
    /**
     * Executes the fused whole-stage JIT pipeline over one Arrow RecordBatch.
     *
     * @param numRows    number of rows in this RecordBatch
     * @param colDescPtr pointer to array of ColDesc structs (3 x i64 per column: data_ptr, null_ptr, null_offset)
     * @param htKeysPtr  pointer to open-addressed hash table key slots (num_group_keys x 16 bytes per slot)
     * @param htGidsPtr  pointer to open-addressed hash table group-id slots (i32 per slot, -1 = empty)
     * @param accPtr     pointer to flat accumulator slab (u64 slots, stride = accStrideU64 per group)
     * @param statePtr   pointer to [num_groups: i64, ht_mask: i64, max_groups: i64]
     * @param anyNulls   0 if all referenced columns have null_count == 0, else 1
     * @return 0 on completion, or (row + 1) if hash table requires resizing
     */
    int executeBatch(
        int numRows,
        long colDescPtr,
        long htKeysPtr,
        long htGidsPtr,
        long accPtr,
        long statePtr,
        int anyNulls
    );
}
