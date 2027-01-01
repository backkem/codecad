// Length-prefixed messages over a WebTransport stream: a 4-byte big-endian
// length, then the bytes. An empty message is a message.

export async function writeMessage(
  writer: WritableStreamDefaultWriter<Uint8Array>,
  data: Uint8Array,
): Promise<void> {
  const frame = new Uint8Array(4 + data.byteLength);
  new DataView(frame.buffer).setUint32(0, data.byteLength, false);
  frame.set(data, 4);
  await writer.write(frame);
}

export class FrameReader {
  private reader: ReadableStreamDefaultReader<Uint8Array>;
  private buffer = new Uint8Array(0);

  constructor(reader: ReadableStreamDefaultReader<Uint8Array>) {
    this.reader = reader;
  }

  private async fill(needed: number): Promise<void> {
    while (this.buffer.byteLength < needed) {
      const { value, done } = await this.reader.read();
      if (done) throw new Error("stream closed");
      const combined = new Uint8Array(
        this.buffer.byteLength + value.byteLength,
      );
      combined.set(this.buffer);
      combined.set(value, this.buffer.byteLength);
      this.buffer = combined;
    }
  }

  async readMessage(): Promise<Uint8Array> {
    await this.fill(4);
    const len = new DataView(
      this.buffer.buffer,
      this.buffer.byteOffset,
    ).getUint32(0, false);
    await this.fill(4 + len);
    const msg = this.buffer.slice(4, 4 + len);
    this.buffer = this.buffer.slice(4 + len);
    return msg;
  }

  /** Give up on the stream; a pending `readMessage` fails. */
  cancel(): void {
    this.reader.cancel().catch(() => {});
  }
}
