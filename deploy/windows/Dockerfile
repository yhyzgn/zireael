FROM rust:bookworm

RUN apt-get update && apt-get install -y --no-install-recommends \
    gcc-mingw-w64-x86-64 \
    g++-mingw-w64-x86-64 \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add x86_64-pc-windows-gnu

ENV CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
ENV CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
ENV AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar

WORKDIR /src
CMD ["cargo", "build", "--release", "--target", "x86_64-pc-windows-gnu", "-p", "ciri-access", "-p", "ciri-media", "-p", "ciri-transport", "-p", "ciri-platform", "-p", "ciri-cli"]
