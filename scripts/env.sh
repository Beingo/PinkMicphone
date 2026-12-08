# KeyBridge 开发环境（Linux 主机交叉编译 Windows x86_64 GNU）
# 仓库根目录由本脚本位置推出，可用 WS=... 覆盖
export WS="${WS:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
export RUSTUP_HOME="$WS/.toolchain/rustup"
export CARGO_HOME="$WS/.toolchain/cargo"
export CARGO_TARGET_DIR="$WS/.toolchain/target"
export RUSTUP_DIST_SERVER="https://mirrors.tuna.tsinghua.edu.cn/rustup"
export CARGO_NET_RETRY=5

# llvm-mingw（交叉链接器 + windres）
for d in "$WS"/.toolchain/llvm-mingw-*; do
  if [ -d "$d/bin" ]; then export LLVM_MINGW="$d"; fi
done
export PATH="$LLVM_MINGW/bin:$CARGO_HOME/bin:$PATH"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="x86_64-w64-mingw32-clang"
export RC="x86_64-w64-mingw32-windres"

# 编译时重映射掉本机绝对路径：否则 strings keybridge.exe 能看到 /home/<user>/... 与依赖路径
_remap=()
[ -n "${WS:-}" ] && _remap+=("--remap-path-prefix=$WS=.")
[ -n "${HOME:-}" ] && _remap+=("--remap-path-prefix=$HOME=~")
if [ ${#_remap[@]} -gt 0 ]; then
  _joined=""
  for _f in "${_remap[@]}"; do
    _joined="${_joined:+$_joined$'\x1f'}$_f"
  done
  export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS:+$CARGO_ENCODED_RUSTFLAGS$'\x1f'}$_joined"
  unset _f _joined
fi
unset _remap
