use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub struct Client {
    process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: u64,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Client {
    fn send(&mut self, msg: Value) -> std::io::Result<()> {
        writeln!(self.input, "{msg}")?;
        self.input.flush()
    }

    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, &'static str> {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}))
            .map_err(|_| "upstream_io")?;
        loop {
            let mut line = String::new();
            if self
                .output
                .read_line(&mut line)
                .map_err(|_| "upstream_io")?
                == 0
            {
                return Err("upstream_closed");
            }
            let msg: Value = serde_json::from_str(&line).map_err(|_| "upstream_json")?;
            if msg["id"] == self.id {
                return msg.get("result").cloned().ok_or("upstream_error");
            }
        }
    }
}

impl Client {
    pub fn connect(mut command: Command) -> Result<Self, Box<dyn std::error::Error>> {
        let mut process = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = process.stdin.take().expect("piped stdin");
        let output = BufReader::new(process.stdout.take().expect("piped stdout"));
        let mut client = Client {
            process,
            input,
            output,
            id: 0,
        };
        let init = client.request(
            "initialize",
            json!({
                "protocolVersion":"2025-11-25", "capabilities":{},
                "clientInfo":{"name":"blitz-benchmark","version":"1"}
            }),
        )?;
        if init["protocolVersion"] != "2025-11-25" {
            return Err("unexpected upstream protocol".into());
        }
        client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
        Ok(client)
    }
}
