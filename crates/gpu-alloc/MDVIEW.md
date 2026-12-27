# Vulkan memory pools

This is gpu-alloc 0.6.2 from crates.io (Apache-2.0 OR MIT), already used
by Blade 0.7.1. Blade selects the prototyping preset internally and does
not expose the configuration to GPUI. The workspace patch can go away
when Blade exposes allocator configuration or adopts suitable defaults.

To reproduce the fork, unpack the published crate with SHA-256
`45cf04b2726f02df5508c6de726acdc90cdf97ac771a9a0ffd8ba10a6e696bf9`.
Keep the normalized manifest, README and sources with LF line endings.
The two preset changes in [config.rs](src/config.rs) are marked
`mdview:`. The initial buddy pool is 256 KiB and dedicated allocations
start at 1 MiB. [freelist.rs](src/freelist.rs) uses `isize::MAX` in
place of two deprecated calls on the pinned toolchain. Allocation,
synchronization, mapping and deallocation algorithms are unchanged.

See the [measurement instructions](../../docs/gpui-fork.md#vulkan-allocations).
