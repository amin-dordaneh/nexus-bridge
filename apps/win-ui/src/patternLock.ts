export class PatternLockGrid {
  private canvas: HTMLCanvasElement;
  private ctx: CanvasRenderingContext2D;
  private selected: number[] = [];
  private drawing = false;
  private pointerPos: { x: number; y: number } | null = null;
  private onChange: (dots: number[]) => void;

  constructor(canvas: HTMLCanvasElement, onChange: (dots: number[]) => void) {
    this.canvas = canvas;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("2D context unavailable");
    this.ctx = ctx;
    this.onChange = onChange;

    this.canvas.addEventListener("pointerdown", (e) => {
      this.drawing = true;
      this.selected = [];
      this.hitTest(e);
    });
    this.canvas.addEventListener("pointermove", (e) => {
      if (!this.drawing) return;
      this.hitTest(e);
    });
    window.addEventListener("pointerup", () => {
      if (this.drawing) {
        this.drawing = false;
        this.pointerPos = null;
        this.draw();
      }
    });
    this.draw();
  }

  public getDots(): number[] {
    return [...this.selected];
  }

  public clear(): void {
    this.selected = [];
    this.pointerPos = null;
    this.onChange([]);
    this.draw();
  }

  private dotCenter(idx: number): { x: number; y: number } {
    const col = idx % 3;
    const row = Math.floor(idx / 3);
    const pad = 40;
    const step = (this.canvas.width - pad * 2) / 2;
    return { x: pad + col * step, y: pad + row * step };
  }

  private hitTest(e: PointerEvent): void {
    const rect = this.canvas.getBoundingClientRect();
    const x = ((e.clientX - rect.left) / rect.width) * this.canvas.width;
    const y = ((e.clientY - rect.top) / rect.height) * this.canvas.height;
    this.pointerPos = { x, y };

    for (let i = 0; i < 9; i++) {
      const c = this.dotCenter(i);
      const dist = Math.hypot(x - c.x, y - c.y);
      if (dist <= 22 && !this.selected.includes(i)) {
        this.selected.push(i);
        this.onChange([...this.selected]);
      }
    }
    this.draw();
  }

  private draw(): void {
    const { ctx, canvas } = this;
    ctx.clearRect(0, 0, canvas.width, canvas.height);

    if (this.selected.length > 0) {
      ctx.strokeStyle = "#3b82f6";
      ctx.lineWidth = 4;
      ctx.lineCap = "round";
      ctx.lineJoin = "round";
      ctx.beginPath();
      const first = this.dotCenter(this.selected[0]);
      ctx.moveTo(first.x, first.y);
      for (let i = 1; i < this.selected.length; i++) {
        const pt = this.dotCenter(this.selected[i]);
        ctx.lineTo(pt.x, pt.y);
      }
      if (this.drawing && this.pointerPos) {
        ctx.lineTo(this.pointerPos.x, this.pointerPos.y);
      }
      ctx.stroke();
    }

    for (let i = 0; i < 9; i++) {
      const c = this.dotCenter(i);
      const active = this.selected.includes(i);
      ctx.beginPath();
      ctx.arc(c.x, c.y, active ? 12 : 8, 0, Math.PI * 2);
      ctx.fillStyle = active ? "#3b82f6" : "#475569";
      ctx.fill();
    }
  }
}
