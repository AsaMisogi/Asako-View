"""保留原来的生成入口，实际绘制和 ICO 编码复用项目已有的 Rust 依赖。"""
from pathlib import Path
import subprocess

if __name__ == "__main__":
    subprocess.run(
        ["cargo", "run", "--locked", "-p", "asakoview-image", "--example", "app_icon"],
        cwd=Path(__file__).resolve().parents[1],
        check=True,
    )
