//! runner-guillotine ENGINE BATCH.BIN RECIPES, where ENGINE is `guillotine` (its interpreter), `guillotine-jit` (every
//! contract is compiled on its first call) or `guillotine+evmlift`. The batch comes from `runner-revm export`. The commands are those of `common::serve`.
const std = @import("std");
const evm = @import("guillotine");
const voltaire = @import("voltaire");
const main_ = @import("main.zig");
const Address = main_.Address;
const Account = evm.Account;

pub const std_options: std.Options = .{ .log_level = .err };

const In = struct {
    data: []const u8,
    at: usize = 0,
    fn take(self: *In, count: usize) []const u8 {
        const s = self.data[self.at..][0..count];
        self.at += count;
        return s;
    }
    fn u(self: *In) u64 {
        return std.mem.readInt(u64, self.take(8)[0..8], .little);
    }
    fn w(self: *In) u256 {
        return std.mem.readInt(u256, self.take(32)[0..32], .little);
    }
    fn a(self: *In) Address {
        return .{ .bytes = self.take(20)[0..20].* };
    }
    fn h(self: *In) [32]u8 {
        return self.take(32)[0..32].*;
    }
    fn b(self: *In) []const u8 {
        return self.take(@intCast(self.u()));
    }
    fn n(self: *In) usize {
        return @intCast(self.u());
    }
};

const Slot = struct { key: u256, value: u256 };
const State = struct { address: Address, balance: u256, nonce: u64, code: usize, code_hash: [32]u8, slots: []Slot };
const Log = struct { address: Address, topics: []u256, data: []const u8 };
const Item = struct {
    block: main_.Block,
    hashes: *[256][32]u8,
    tx: main_.Tx,
    pre: []State,
    logs: []Log,
    post: []State,
};
const Code = struct { hash: [32]u8, bytes: [:0]const u8 };

fn readSlots(in: *In, al: std.mem.Allocator) ![]Slot {
    const slots = try al.alloc(Slot, in.n());
    for (slots) |*s| s.* = .{ .key = in.w(), .value = in.w() };
    return slots;
}

fn load(al: std.mem.Allocator, in: *In, codes: *[]Code) ![]Item {
    codes.* = try al.alloc(Code, in.n());
    for (codes.*) |*c| {
        const hash = in.h();
        const bytes = in.b();
        // As much zeroed room after the code as Guillotine's database wants.
        const padded = try al.alloc(u8, bytes.len + evm.Database.code_pad_len);
        @memset(padded[bytes.len..], 0);
        @memcpy(padded[0..bytes.len], bytes);
        c.* = .{ .hash = hash, .bytes = padded[0..bytes.len :0] };
    }
    const items = try al.alloc(Item, in.n());
    for (items) |*it| {
        const blk = &it.block;
        blk.* = std.mem.zeroes(main_.Block);
        blk.number = in.u();
        blk.timestamp = in.u();
        blk.coinbase = in.a();
        blk.prev_randao = in.h();
        blk.base_fee = in.u();
        blk.gas_limit = in.u();
        blk.excess_blob_gas = in.u();
        blk.blob_base_fee = @intCast(in.w());
        blk.beacon_root = null;
        it.hashes = try al.create([256][32]u8);
        it.hashes.* = @splat(@splat(0));
        for (0..in.n()) |_| {
            const number = in.u();
            it.hashes[@intCast(blk.number - 1 - number)] = in.h();
        }
        const tx = &it.tx;
        tx.tx_type = @intCast(in.u());
        tx.from = in.a();
        const is_call = in.u() == 1;
        const to = in.a();
        tx.to = if (is_call) to else null;
        tx.nonce = in.u();
        tx.gas = in.u();
        tx.gas_price = @intCast(in.w());
        const has_priority = in.u() == 1;
        const priority: u128 = @intCast(in.w());
        tx.max_fee_per_gas = if (has_priority) tx.gas_price else null;
        tx.max_priority_fee_per_gas = priority;
        const blob_fee = in.w();
        tx.max_fee_per_blob_gas = if (tx.tx_type == 3) blob_fee else null;
        tx.value = in.w();
        tx.input = try al.dupe(u8, in.b());
        const list = try al.alloc(main_.AccessEntry, in.n());
        for (list) |*entry| {
            const address = in.a();
            const keys = try al.alloc(u256, in.n());
            for (keys) |*key| key.* = in.w();
            entry.* = .{ .address = address, .storage_keys = keys };
        }
        tx.access_list = list;
        tx.blob_hashes = try al.alloc([32]u8, in.n());
        for (tx.blob_hashes) |*hash| hash.* = in.h();
        tx.authorizations = try al.alloc(main_.Authorization, in.n());
        for (tx.authorizations) |*auth| {
            auth.* = .{ .chain_id = @intCast(in.w()), .address = in.a(), .nonce = in.u(), .v = in.u(), .r = undefined, .s = undefined };
            std.mem.writeInt(u256, &auth.r, in.w(), .big);
            std.mem.writeInt(u256, &auth.s, in.w(), .big);
        }
        it.pre = try al.alloc(State, in.n());
        for (it.pre) |*s| {
            s.address = in.a();
            s.balance = in.w();
            s.nonce = in.u();
            s.code = in.n();
            s.code_hash = codes.*[s.code].hash;
            s.slots = try readSlots(in, al);
        }
        tx.expected_status = in.u() == 1;
        tx.expected_gas_used = in.u();
        it.logs = try al.alloc(Log, in.n());
        for (it.logs) |*log| {
            log.address = in.a();
            log.topics = try al.alloc(u256, in.n());
            for (log.topics) |*topic| topic.* = in.w();
            log.data = in.b();
        }
        it.post = try al.alloc(State, in.n());
        for (it.post) |*s| {
            s.* = .{ .address = in.a(), .balance = in.w(), .nonce = in.u(), .code = 0, .code_hash = in.h(), .slots = undefined };
            s.slots = try readSlots(in, al);
        }
    }
    return items;
}

fn delegate(code: []const u8) ?Address {
    if (code.len != 23 or code[0] != 0xef or code[1] != 0x01 or code[2] != 0x00) return null;
    return .{ .bytes = code[3..23].* };
}

fn populate(db: *evm.Database, it: *const Item, codes: []const Code) !void {
    for (it.pre) |s| {
        const code = codes[s.code];
        if (s.balance != 0 or s.nonce != 0 or code.bytes.len != 0) {
            var account = Account.zero();
            account.balance = s.balance;
            account.nonce = s.nonce;
            if (delegate(code.bytes)) |target| {
                account.delegated_address = target;
            } else if (code.bytes.len != 0) {
                account.code_hash = code.hash;
                try db.set_code_borrowed_hashed(code.hash, code.bytes);
            }
            try db.set_account(s.address.bytes, account);
        }
        for (s.slots) |slot| if (slot.value != 0) try db.set_storage(s.address.bytes, slot.key, slot.value);
    }
}

fn verify(logs: []const evm.TxLog, db: *evm.Database, it: *const Item, receipt: anytype) ?[]const u8 {
    if (receipt.success != it.tx.expected_status) return "success";
    if (receipt.gas_used != it.tx.expected_gas_used) return "gas used";
    if (logs.len != it.logs.len) return "number of logs";
    for (it.logs, 0..) |want, i| {
        const got = logs[i];
        if (!std.mem.eql(u8, &got.address.bytes, &want.address.bytes) or !std.mem.eql(u256, got.topics, want.topics) or
            !std.mem.eql(u8, got.data, want.data)) return "log";
    }
    for (it.post) |want| {
        const got = (db.get_account(want.address.bytes) catch return "database") orelse Account.zero();
        if (got.balance != want.balance) return "balance";
        if (got.nonce != want.nonce) return "nonce";
        var hash = got.code_hash;
        if (std.mem.allEqual(u8, &hash, 0)) hash = voltaire.EMPTY_CODE_HASH;
        if (got.delegated_address) |target| {
            var code: [23]u8 = undefined;
            code[0..3].* = .{ 0xef, 0x01, 0x00 };
            code[3..23].* = target.bytes;
            std.crypto.hash.sha3.Keccak256.hash(&code, &hash, .{});
        }
        if (!std.mem.eql(u8, &hash, &want.code_hash)) return "code hash";
        for (want.slots) |slot| {
            if ((db.get_storage(want.address.bytes, slot.key) catch return "database") != slot.value) return "slot";
        }
    }
    return null;
}

const Ctx = struct { io: std.Io, name: []const u8, recipes: [:0]const u8, items: []Item, codes: []Code, err: ?anyerror = null };

fn work(comptime Vm: type, ctx: *Ctx) !void {
    // As Guillotine's own replay does it.
    var huge_pages = evm.HugePageAllocator.init(std.heap.smp_allocator);
    const al = huge_pages.allocator();
    var dummy = evm.Database.init(al);
    const vm = try al.create(Vm);
    vm.* = try Vm.init(al, &dummy, .{ .chain_id = 1, .number = 1, .timestamp = 1, .difficulty = 0, .gas_limit = 60_000_000, .coinbase = voltaire.ZERO_ADDRESS, .base_fee = 1, .prev_randao = @splat(0) }, .{ .gas_limit = 60_000_000, .coinbase = voltaire.ZERO_ADDRESS, .chain_id = 1 }, 0, voltaire.ZERO_ADDRESS);
    if (comptime Vm.JitBridge != void) {
        var policy: evm.TierPolicy = .eager;
        policy.cache_capacity = 4096;
        try main_.configureJitEx(Vm, vm, .{ .policy = policy });
    }
    var compiled: usize = 0;
    if (comptime Vm.evmlift != void) {
        const codes = try al.alloc(evm.evmlift_host.Code, ctx.codes.len);
        for (codes, ctx.codes) |*to, from| to.* = .{ .hash = from.hash, .bytes = .{ .ptr = from.bytes.ptr, .len = from.bytes.len } };
        compiled = Vm.evmlift.open(ctx.recipes, codes);
    }
    var out_buf: [65536]u8 = undefined;
    var stdout = std.Io.File.stdout().writer(ctx.io, &out_buf);
    const out = &stdout.interface;
    var in_buf: [4096]u8 = undefined;
    var stdin = std.Io.File.stdin().reader(ctx.io, &in_buf);
    var runs: std.ArrayList(u64) = .empty;
    if (comptime Vm.JitBridge != void) try out.print("compiled contracts on their first call\n", .{}) else try out.print("compiled {d} contracts\n", .{compiled});
    try out.print("ready\n", .{});
    try out.flush();
    while (try stdin.interface.takeDelimiter('\n')) |line| {
        if (std.mem.startsWith(u8, line, "write ")) {
            // One line per run.
            var file = try std.Io.Dir.cwd().createFile(ctx.io, line[6..], .{});
            defer file.close(ctx.io);
            var file_buf: [65536]u8 = undefined;
            var writer = file.writer(ctx.io, &file_buf);
            for (runs.items, 1..) |ns, i| try writer.interface.print("{d}{s}", .{ ns, if (i % ctx.items.len == 0) "\n" else " " });
            try writer.interface.flush();
            try out.print("written\n", .{});
            try out.flush();
            continue;
        }
        const check = std.mem.eql(u8, line, "check");
        var ok: usize = 0;
        var total: u64 = 0;
        for (ctx.items, 0..) |*it, index| {
            var db = evm.Database.init(al);
            defer db.deinit();
            try populate(&db, it, ctx.codes);
            vm.database = &db;
            defer vm.database = &dummy;
            const blk = &it.block;
            vm.block_info = .{ .chain_id = 1, .number = blk.number, .parent_hash = it.hashes[0], .timestamp = blk.timestamp, .difficulty = 0, .gas_limit = blk.gas_limit, .coinbase = blk.coinbase, .base_fee = blk.base_fee, .prev_randao = blk.prev_randao, .blob_base_fee = blk.blob_base_fee, .excess_blob_gas = blk.excess_blob_gas, .blob_gas_used = 0, .block_hashes = it.hashes, .beacon_root = null };
            vm.context = .{ .gas_limit = blk.gas_limit, .coinbase = blk.coinbase, .chain_id = 1, .blob_base_fee = blk.blob_base_fee };
            var logs: []const evm.TxLog = &.{};
            const start = main_.nowNs(ctx.io);
            if (comptime Vm.evmlift != void) evm.evmlift_host.env_is_new = true;
            const receipt = main_.executeOneTxValidating(al, vm, &it.tx, if (check) &logs else null);
            const ns = main_.nowNs(ctx.io) - start;
            total += ns;
            if (check) {
                const wrong = if (receipt) |r| verify(logs, &db, it, r) else |err| @errorName(err);
                if (wrong) |what| try out.print("differs {d}: {s}\n", .{ index, what }) else ok += 1;
            } else try runs.append(al, ns);
        }
        if (check) {
            try out.print("match {d} of {d}", .{ ok, ctx.items.len });
            if (comptime Vm.evmlift != void) try out.print(", {d} native", .{evm.evmlift_host.native_calls});
            try out.print("\n", .{});
        } else try out.print("ns {d}\n", .{total});
        try out.flush();
    }
}

fn threadMain(ctx: *Ctx) void {
    const result = if (std.mem.eql(u8, ctx.name, "guillotine"))
        work(main_.EvmType, ctx)
    else if (std.mem.eql(u8, ctx.name, "guillotine+evmlift"))
        work(main_.LiftEvmType, ctx)
    else if (std.mem.eql(u8, ctx.name, "guillotine-jit"))
        work(main_.JitEvmType, ctx)
    else
        error.NoSuchEngine;
    result catch |err| {
        ctx.err = err;
    };
}

pub fn main(init: std.process.Init) !void {
    const arena = init.arena.allocator();
    const args = try init.minimal.args.toSlice(arena);
    var file = try std.Io.Dir.cwd().openFile(init.io, args[2], .{});
    var buffer: [65536]u8 = undefined;
    var reader = file.reader(init.io, &buffer);
    var in: In = .{ .data = try reader.interface.allocRemaining(arena, .unlimited) };
    var ctx: Ctx = .{ .io = init.io, .name = args[1], .recipes = args[3], .items = undefined, .codes = undefined };
    ctx.items = try load(arena, &in, &ctx.codes);
    const thread = try std.Thread.spawn(.{ .stack_size = 1 << 30 }, threadMain, .{&ctx});
    thread.join();
    if (ctx.err) |err| return err;
}
