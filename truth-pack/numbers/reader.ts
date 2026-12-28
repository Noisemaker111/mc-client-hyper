/** Walks a recorded or answered file. */
export class Reader {
  at = 0;
  view: DataView;
  constructor(public b: Buffer, public little = false) { this.view = new DataView(b.buffer, b.byteOffset, b.byteLength); }
  u8() { return this.b[this.at++]!; }
  i8() { return (this.b[this.at++]! << 24) >> 24; }
  u16() { this.at += 2; return this.view.getUint16(this.at - 2, this.little); }
  i16() { this.at += 2; return this.view.getInt16(this.at - 2, this.little); }
  i32() { this.at += 4; return this.view.getInt32(this.at - 4, this.little); }
  u32() { this.at += 4; return this.view.getUint32(this.at - 4, this.little); }
  f32() { this.at += 4; return this.view.getFloat32(this.at - 4, this.little); }
  utf() { const n = this.u16(); this.at += n; return this.b.toString("latin1", this.at - n, this.at); }
}
