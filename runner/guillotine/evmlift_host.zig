//! Runs contracts that evmlift compiled, on this EVM's state. Measurement harness only: one thread, one fork (Osaka).
const std = @import("std");
const fork_gas = @import("frame/fork_gas.zig");
const slot_hash = @import("storage/slot_hash.zig");
const slot_key = @import("storage/slot_key.zig");
const eips = @import("eips_and_hardforks/eips.zig");
const primitives = @import("voltaire");
const Address = @import("voltaire").Address.Address;

const Word = [4]u64;
const Access = u8;
const failed: Access = 2;

const Bytes = extern struct {
    ptr: ?[*]const u8,
    len: usize,
    fn of(s: []const u8) Bytes {
        return .{ .ptr = s.ptr, .len = s.len };
    }
    fn slice(b: Bytes) []const u8 {
        return if (b.len == 0) &.{} else b.ptr.?[0..b.len];
    }
};
const Slot = extern struct { original: Word, previous: Word };
const Target = extern struct { access: Access, is_empty: u8, has_delegate: u8 = 0, delegate: Address20 = undefined };
const Call = extern struct { kind: u8, is_static: u8, gas: u64, code_address: *const Address20, address: *const Address20, caller: *const Address20, value: *const Word, input: Bytes };
const Create = extern struct { gas: u64, caller: *const Address20, value: *const Word, init_code: Bytes, salt: ?*const Word };
const Ended = extern struct { status: u8, gas_left: u64, output: Bytes, created: [20]u8 };
const Gone = extern struct { access: Access, had_value: u8, target_exists: u8 };
const Address20 = [20]u8;
const Env = extern struct { origin: [20]u8, gas_price: Word, coinbase: [20]u8, timestamp: Word, number: Word, prevrandao: Word, gas_limit: Word, chain_id: Word, base_fee: Word, blob_base_fee: Word };
const Input = extern struct { gas: u64, address: *const Address20, caller: *const Address20, value: *const Word, input: Bytes, is_static: u8, env: *const Env };
pub const Output = extern struct { outcome: u8, gas_left: u64, output: Bytes, capacity: usize };
pub const Program = opaque {};
pub const Code = extern struct { hash: [32]u8, bytes: Bytes };

extern fn evmlift_open(callbacks: *const anyopaque, codes: [*]const Code, count: usize, ctx: ?*anyopaque, found: *const fn (?*anyopaque, *const [32]u8, *const Program) callconv(.c) void) usize;
extern fn evmlift_run(program: *const Program, vm: *anyopaque, input: *const Input, out: *Output) void;
extern fn evmlift_free(out: *const Output) void;
extern fn evmlift_ecrecover(hash: *const [32]u8, signature: *const [64]u8, y_is_odd: bool, address: *[20]u8) bool;

const Hashes = struct {
    pub fn hash(_: Hashes, k: [32]u8) u64 {
        return std.mem.readInt(u64, k[0..8], .little);
    }
    pub fn eql(_: Hashes, a: [32]u8, b: [32]u8) bool {
        return std.mem.eql(u8, &a, &b);
    }
};
var programs: std.HashMapUnmanaged([32]u8, *const Program, Hashes, 50) = .empty;
var env: Env = undefined;
/// Set by the runner before each transaction.
pub var env_is_new = true;
pub var native_calls: u64 = 0;

fn word(v: u256) Word {
    return @bitCast(v);
}
fn int(w: *const Word) u256 {
    return @bitCast(w.*);
}

pub inline fn find(hash: [32]u8) ?*const Program {
    return programs.get(hash);
}

/// In place of the `executeInto` of Guillotine's `ecrecover`.
pub fn ecrecover(input: []const u8, out: *[32]u8) []const u8 {
    var padded: [128]u8 = @splat(0);
    const len = @min(input.len, 128);
    @memcpy(padded[0..len], input[0..len]);
    const v = std.mem.readInt(u256, padded[32..64], .big);
    if (v != 27 and v != 28) return &.{};
    out.* = @splat(0);
    return if (evmlift_ecrecover(padded[0..32], padded[64..128], v == 28, out[12..32])) out else &.{};
}

pub fn Host(comptime E: type) type {
    return struct {
        const Frame = E.Frame;
        const cold_account = E.AccessList.COLD_ACCOUNT_ACCESS_COST;
        const cold_slot = E.AccessList.COLD_SLOAD_COST;
        const hardfork = Frame.config.hardfork;

        const callbacks = extern struct {
            sload: *const anyopaque,
            sstore: *const anyopaque,
            tload: *const anyopaque,
            tstore: *const anyopaque,
            log: *const anyopaque,
            balance: *const anyopaque,
            code: *const anyopaque,
            code_hash: *const anyopaque,
            block_hash: *const anyopaque,
            blob_hash: *const anyopaque,
            call_target: *const anyopaque,
            call: *const anyopaque,
            create: *const anyopaque,
            selfdestruct: *const anyopaque,
        }{ .sload = &sload, .sstore = &sstore, .tload = &tload, .tstore = &tstore, .log = &log, .balance = &balance, .code = &code, .code_hash = &codeHash, .block_hash = &blockHash, .blob_hash = &blobHash, .call_target = &callTarget, .call = &call, .create = &create, .selfdestruct = &selfdestruct };

        /// Compiles contracts, and returns how many evmlift accepted.
        pub fn open(codes: []const Code) usize {
            return evmlift_open(&callbacks, codes.ptr, codes.len, null, &add);
        }
        fn add(_: ?*anyopaque, hash: *const [32]u8, program: *const Program) callconv(.c) void {
            programs.put(std.heap.c_allocator, hash.*, program) catch @panic("memory");
        }

        fn vmOf(p: *anyopaque) *E {
            return @ptrCast(@alignCast(p));
        }

        /// Runs `frame` to its end. `free` must follow when nobody reads its output any more.
        pub fn run(vm: *E, program: *const Program, frame: *Frame, out: *Output) Frame.Error {
            native_calls += 1;
            if (env_is_new) {
                env_is_new = false;
                const b = vm.get_block_info();
                env = .{ .origin = vm.get_tx_origin().bytes, .gas_price = word(vm.get_gas_price()), .coinbase = b.coinbase.bytes, .timestamp = word(b.timestamp), .number = word(b.number), .prevrandao = word(std.mem.readInt(u256, &b.prev_randao, .big)), .gas_limit = word(b.gas_limit), .chain_id = word(vm.get_chain_id()), .base_fee = word(b.base_fee), .blob_base_fee = word(vm.get_blob_base_fee()) };
            }
            const value = word(frame.value);
            const input: Input = .{ .gas = @intCast(frame.gas_remaining), .address = &frame.contract_address.bytes, .caller = &frame.caller.bytes, .value = &value, .input = .of(frame.calldata_slice), .is_static = @intFromBool(vm.is_static_context()), .env = &env };
            evmlift_run(program, vm, &input, out);
            frame.gas_remaining = @intCast(out.gas_left);
            frame.output_data = out.output.slice();
            return switch (out.outcome) {
                0 => error.Return,
                1 => error.REVERT,
                2 => error.OutOfGas,
                else => if (vm.host_failure != null) error.AllocationError else std.debug.panic("evmlift ended with outcome {d}", .{out.outcome}),
            };
        }
        pub fn free(out: *const Output) void {
            evmlift_free(out);
        }

        const has_epoch = @hasField(E.Db, "storage_epoch");

        fn warmEntry(vm: *E, address: [20]u8, slot: u256) ?*E.WarmSlotEntry {
            const ws = vm.warm_slots orelse return null;
            if (vm.warm_slots_db_ptr != @intFromPtr(vm.database)) return null;
            const e = &ws[E.warmSlotIndex(address, slot)];
            return if (e.journal_ver == vm.journal.version and e.access_ver == vm.access_list.version and
                e.db_epoch == vm.database.storage_epoch and e.slotU256() == slot and
                slot_key.bytesEqual(20, &e.address, &address)) e else null;
        }

        /// As the interpreter's SLOAD.
        fn sload(p: *anyopaque, a: *const Address20, k: *const Word, v: *Word) callconv(.c) Access {
            const vm = vmOf(p);
            const slot = int(k);
            if (warmEntry(vm, a.*, slot)) |e| {
                v.* = if (e.slotPtr()) |ptr| word(ptr.*) else @splat(0);
                return 0;
            }
            const address: Address = .{ .bytes = a.* };
            const db = vm.database;
            const hash = slot_hash.hash(a.*, slot);
            const ws = vm.getWarmSlotsFor(@intFromPtr(db)) catch return failed;
            const cost = vm.access_storage_slot_hashed(address, slot, hash) catch return failed;
            const is_cold = cost == cold_slot;
            const read = db.read_storage_entry_hashed(a.*, slot, hash);
            if (read.slot_ptr != null or read.value == 0) {
                const known_original = is_cold or !vm.journal.original_storage_dirty;
                ws[E.warmSlotIndex(a.*, slot)] = E.WarmSlotEntry.make(slot, if (known_original) read.value else 0, vm.journal.version, vm.access_list.version, db.storage_epoch, 0, read.slot_ptr, a.*, known_original, false, read.writable);
            }
            v.* = word(read.value);
            return @intFromBool(is_cold);
        }

        /// The interpreter's refund counter is one for the transaction, so evmlift's own count is not used.
        fn refund(vm: *E, original: u256, current: u256, new: u256) void {
            const cost = fork_gas.sstoreCostFor(hardfork, .{ .original = original, .current = current, .new = new, .is_cold = false });
            if (cost.refund > 0) vm.gas_refund_counter += @intCast(cost.refund) else if (cost.refund < 0) vm.gas_refund_counter -= @intCast(-cost.refund);
        }

        /// As the interpreter's SSTORE.
        fn sstore(p: *anyopaque, a: *const Address20, k: *const Word, v: *const Word, out: *Slot) callconv(.c) Access {
            const vm = vmOf(p);
            const slot = int(k);
            const value = int(v);
            const db = vm.database;
            const address: Address = .{ .bytes = a.* };
            if (warmEntry(vm, a.*, slot)) |e| if (e.has_original) {
                const original = e.originalU256();
                const current: u256 = if (e.slotPtr()) |ptr| ptr.* else 0;
                out.* = .{ .original = word(original), .previous = word(current) };
                refund(vm, original, current, value);
                if (value == current) return 0;
                const epoch = db.snapshot_epoch;
                if (e.writable and e.original_recorded and e.undo_snapshot_ver == epoch and (current == 0) == (value == 0)) {
                    if (e.slotPtr()) |ptr| {
                        ptr.* = value;
                        return 0;
                    }
                }
                const hash = slot_hash.hash(a.*, slot);
                if (!e.original_recorded) {
                    vm.record_storage_change_hashed(address, slot, hash, original) catch return failed;
                    e.original_recorded = true;
                }
                if (e.writable) if (e.slotPtr()) |ptr| {
                    if (e.undo_snapshot_ver == epoch and (current == 0) == (value == 0)) {
                        ptr.* = value;
                        return 0;
                    }
                    if (db.try_update_slot_fast(a.*, slot, hash, ptr, current, value)) {
                        e.undo_snapshot_ver = epoch;
                        return 0;
                    }
                };
                const new_ptr = db.set_storage_hashed_ptr(a.*, slot, hash, value) catch return failed;
                e.db_epoch = db.storage_epoch;
                e.undo_snapshot_ver = epoch;
                e.setSlotPtr(new_ptr);
                e.writable = true;
                return 0;
            };
            const hash = slot_hash.hash(a.*, slot);
            const read = db.read_storage_entry_hashed(a.*, slot, hash);
            const current = read.value;
            const is_cold = (vm.access_storage_slot_hashed(address, slot, hash) catch return failed) == cold_slot;
            const recorded = vm.get_original_storage_hashed(address, slot, hash);
            const original = recorded orelse current;
            out.* = .{ .original = word(original), .previous = word(current) };
            refund(vm, original, current, value);
            var ptr = read.slot_ptr;
            var writable = read.writable;
            if (value != current) {
                if (recorded == null) vm.record_storage_change_hashed(address, slot, hash, original) catch return failed;
                const updated = if (read.writable) (if (read.slot_ptr) |sp| db.try_update_slot_fast(a.*, slot, hash, sp, current, value) else false) else false;
                if (!updated) {
                    ptr = (if (!read.writable) db.set_absent_storage_hashed_ptr(a.*, slot, hash, value) else db.set_storage_hashed_ptr(a.*, slot, hash, value)) catch return failed;
                    writable = true;
                }
            }
            if (ptr != null or value == 0) {
                const ws = vm.getWarmSlotsFor(@intFromPtr(db)) catch return failed;
                ws[E.warmSlotIndex(a.*, slot)] = E.WarmSlotEntry.make(slot, original, vm.journal.version, vm.access_list.version, db.storage_epoch, if (value != current) db.snapshot_epoch else 0, ptr, a.*, true, recorded != null or value != current, writable);
            }
            return @intFromBool(is_cold);
        }

        fn tload(p: *anyopaque, a: *const Address20, k: *const Word, v: *Word) callconv(.c) void {
            v.* = word(vmOf(p).database.get_transient_storage(a.*, int(k)) catch @panic("tload"));
        }
        fn tstore(p: *anyopaque, a: *const Address20, k: *const Word, v: *const Word) callconv(.c) void {
            vmOf(p).database.set_transient_storage(a.*, int(k), int(v)) catch @panic("tstore");
        }
        fn log(p: *anyopaque, a: *const Address20, topics: [*]const Word, count: usize, data: Bytes) callconv(.c) void {
            var words: [4]u256 = undefined;
            for (words[0..count], topics[0..count]) |*to, *from| to.* = int(from);
            vmOf(p).emit_log_unchecked(.{ .bytes = a.* }, words[0..count], data.slice()) catch @panic("log");
        }

        fn access(vm: *E, a: *const Address20) Access {
            const cost = vm.access_address(.{ .bytes = a.* }) catch return failed;
            return @intFromBool(cost == cold_account);
        }
        fn balance(p: *anyopaque, a: *const Address20, v: *Word) callconv(.c) Access {
            const r = access(vmOf(p), a);
            v.* = word(vmOf(p).get_balance(.{ .bytes = a.* }));
            return r;
        }
        fn code(p: *anyopaque, a: *const Address20, v: *Bytes) callconv(.c) Access {
            const r = access(vmOf(p), a);
            v.* = .of(vmOf(p).get_code(.{ .bytes = a.* }) catch return failed);
            return r;
        }
        fn codeHash(p: *anyopaque, a: *const Address20, v: *Word) callconv(.c) Access {
            const r = access(vmOf(p), a);
            v.* = @splat(0);
            const account = (vmOf(p).database.get_account(a.*) catch return failed) orelse return r;
            var hash = account.code_hash;
            if (account.get_effective_code_address()) |delegate| {
                var designator: [23]u8 = undefined;
                designator[0..3].* = .{ 0xef, 0x01, 0x00 };
                designator[3..].* = delegate.bytes;
                std.crypto.hash.sha3.Keccak256.hash(&designator, &hash, .{});
            } else if (std.mem.allEqual(u8, &hash, 0) or std.mem.eql(u8, &hash, &primitives.EMPTY_CODE_HASH)) {
                if (account.nonce == 0 and account.balance == 0) return r;
                hash = primitives.EMPTY_CODE_HASH;
            }
            v.* = word(std.mem.readInt(u256, &hash, .big));
            return r;
        }
        fn blockHash(p: *anyopaque, n: *const Word, v: *Word) callconv(.c) void {
            v.* = @splat(0);
            const number = std.math.cast(u64, int(n)) orelse return;
            if (vmOf(p).get_block_hash(number)) |hash| v.* = word(std.mem.readInt(u256, &hash, .big));
        }
        fn blobHash(p: *anyopaque, n: *const Word, v: *Word) callconv(.c) void {
            v.* = if (vmOf(p).get_blob_hash(int(n))) |hash| word(std.mem.readInt(u256, &hash, .big)) else @splat(0);
        }

        /// What `callTarget` found, for the `call` that follows.
        const Found = union(enum) { code: struct { hash: [32]u8, bytes: []const u8 }, precompile, empty, other };
        var found: Found = .other;
        /// Of the last account that `callTarget` found. It is looked up next, unless the gas does not suffice.
        var delegate_next: ?Address20 = null;

        fn callTarget(p: *anyopaque, a: *const Address20, out: *Target) callconv(.c) void {
            const vm = vmOf(p);
            const address: Address = .{ .bytes = a.* };
            const is_delegate = if (delegate_next) |next| std.mem.eql(u8, &next, a) else false;
            delegate_next = null;
            // `call` gets the address of the account that delegates, which `inner_call` handles.
            defer if (is_delegate) {
                found = .other;
            };
            const precompile = E.isBuiltinPrecompileActive(address);
            if (!precompile) if (vm.database.cachedCode(a.*)) |hit| {
                found = .{ .code = .{ .hash = hit.hash, .bytes = hit.bytes } };
                const cost = vm.accessNonPrecompileAddress(address) catch return;
                out.* = .{ .access = @intFromBool(cost == cold_account), .is_empty = 0 };
                return;
            };
            const r = access(vm, a);
            const account = (vm.database.get_account(a.*) catch return) orelse {
                found = if (precompile) .precompile else .empty;
                out.* = .{ .access = r, .is_empty = 1 };
                return;
            };
            out.* = .{ .access = r, .is_empty = @intFromBool(account.is_empty()) };
            if (account.get_effective_code_address()) |delegate| {
                found = .other;
                out.has_delegate = 1;
                out.delegate = delegate.bytes;
                delegate_next = delegate.bytes;
                return;
            }
            found = if (precompile) .precompile else if (!account.has_code()) .empty else .other;
        }

        fn end(vm: *E, out: *Ended, success: bool, gas_left: u64) void {
            const failure = vm.host_failure != null;
            out.* = .{ .status = if (failure) 2 else @intFromBool(success), .gas_left = gas_left, .output = .of(vm.get_return_data() orelse &.{}), .created = undefined };
        }

        fn call(p: *anyopaque, r: *const Call, out: *Ended) callconv(.c) void {
            const vm = vmOf(p);
            const value = int(r.value);
            const target: Address = .{ .bytes = r.code_address.* };
            const address: Address = .{ .bytes = r.address.* };
            const caller: Address = .{ .bytes = r.caller.* };
            const input = r.input.slice();
            const max = E.max_call_depth_const;
            // The interpreter's fast paths, on the same conditions.
            if ((value == 0 or r.kind == 2) and r.kind != 1 and vm.host_failure == null and vm.canSkipStaticSnapshot()) switch (found) {
                .code => |c| if (vm.depth <= max) {
                    const o = switch (r.kind) {
                        0 => vm.executeNestedCallCode(caller, target, c.hash, c.bytes, input, r.gas, &.{}),
                        2 => vm.executeNestedDelegateCode(caller, address, target, value, c.hash, c.bytes, input, r.gas, &.{}),
                        else => vm.executeNestedStaticCode(caller, target, c.hash, c.bytes, input, r.gas, &.{}),
                    };
                    return end(vm, out, o.success, o.gas_left);
                },
                .precompile => if (vm.depth < max and vm.isFastBuiltinPrecompile(target)) {
                    const o = vm.executeFastBuiltinPrecompile(target, input, r.gas, &.{});
                    return end(vm, out, o.success, o.gas_left);
                },
                .empty => if (vm.depth <= max) {
                    if (r.kind != 2) vm.touchForPruning(target) catch @panic("touch");
                    vm.clear_return_data();
                    return end(vm, out, true, r.gas);
                },
                .other => {},
            };
            var result = vm.inner_call(switch (r.kind) {
                0 => .{ .call = .{ .caller = caller, .to = target, .value = value, .input = input, .gas = r.gas } },
                1 => .{ .callcode = .{ .caller = caller, .to = target, .value = value, .input = input, .gas = r.gas } },
                2 => .{ .delegatecall = .{ .caller = caller, .to = target, .input = input, .gas = r.gas, .context_address = address } },
                else => .{ .staticcall = .{ .caller = caller, .to = target, .input = input, .gas = r.gas } },
            });
            defer if (result.trace) |*trace| trace.deinit();
            end(vm, out, result.success, result.gas_left);
        }

        fn create(p: *anyopaque, r: *const Create, out: *Ended) callconv(.c) void {
            const vm = vmOf(p);
            // evmlift has already charged for the creation and kept 1/64, both of which `inner_call` does as well.
            var all = r.gas + r.gas / 63;
            while (all - all / 64 < r.gas) all += 1;
            while (all - all / 64 > r.gas) all -= 1;
            const init_code = r.init_code.slice();
            const words: u64 = (init_code.len + 31) / 32;
            const paid = 32000 + words * @as(u64, if (r.salt == null) 2 else 8);
            const caller: Address = .{ .bytes = r.caller.* };
            var result = vm.inner_call(if (r.salt) |salt|
                .{ .create2 = .{ .caller = caller, .value = int(r.value), .init_code = init_code, .salt = int(salt), .gas = all + paid } }
            else
                .{ .create = .{ .caller = caller, .value = int(r.value), .init_code = init_code, .gas = all + paid } });
            defer if (result.trace) |*trace| trace.deinit();
            end(vm, out, result.success, result.gas_left - all / 64);
            if (result.created_address) |created| out.created = created.bytes;
        }

        fn selfdestruct(p: *anyopaque, a: *const Address20, t: *const Address20, out: *Gone) callconv(.c) void {
            const vm = vmOf(p);
            out.access = access(vm, t);
            out.had_value = @intFromBool(vm.get_balance(.{ .bytes = a.* }) != 0);
            const account = vm.database.get_account(t.*) catch @panic("selfdestruct");
            out.target_exists = @intFromBool(if (account) |x| !x.is_empty() else false);
            vm.mark_for_destruction(.{ .bytes = a.* }, .{ .bytes = t.* }) catch @panic("selfdestruct");
        }
    };
}
