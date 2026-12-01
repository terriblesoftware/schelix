// Schelix: lets editors (Helix via the `schelix` language server) evaluate code
// in this sclang over OSC. The post window is this sclang's own output.
//
// Protocol (all messages must come from 127.0.0.1 and carry the session token):
//   /schelix/eval      id token path code(blob)  -> /schelix/reply id status payload
//   /schelix/stop      id token                  -> /schelix/reply id "ok" ""
//   /schelix/recompile id token                  -> /schelix/reply id "ok" ""
//   /schelix/ping      id token                  -> /schelix/reply id "pong" version
// status: "ok" | "parse_error" | "runtime_error" | "pong"; payload is a UTF-8 blob
// (or "" when empty).
//
// The port and token are written to $XDG_STATE_HOME/schelix/state
// (default ~/.local/state/schelix/state) as "<port> <token>", mode 0600, and
// removed again when this sclang quits. The last sclang started owns the file.

Schelix {
	classvar <version = "0.1.0";
	classvar <token, <statePath, <running = false;
	classvar <>autoStart = true, <>verbose = false;
	classvar <>maxResultLength = 500;

	*initClass {
		StartUp.add {
			if(autoStart) { this.start };
		};
		// also runs before a class library recompile; StartUp starts us again
		ShutDown.add { this.prRemoveState };
	}

	*start {
		this.prWriteState;
		this.prDef(\schelixEval, '/schelix/eval', { |id, msg, addr|
			this.prEval(id, msg[3], msg[4], addr);
		});
		this.prDef(\schelixStop, '/schelix/stop', { |id, msg, addr|
			{
				thisProcess.stop;
				this.prReply(addr, id, "ok", "");
			}.defer;
		});
		this.prDef(\schelixRecompile, '/schelix/recompile', { |id, msg, addr|
			this.prReply(addr, id, "ok", "");
			{ thisProcess.recompile }.defer(0.05);
		});
		this.prDef(\schelixPing, '/schelix/ping', { |id, msg, addr|
			this.prReply(addr, id, "pong", version ++ " " ++ NetAddr.langPort);
		});
		running = true;
		"Schelix % listening on port %".format(version, NetAddr.langPort).postln;
	}

	*stop {
		[\schelixEval, \schelixStop, \schelixRecompile, \schelixPing].do { |key|
			OSCdef(key).free;
		};
		this.prRemoveState;
		token = nil;
		running = false;
	}

	*stateDir {
		var base = "XDG_STATE_HOME".getenv;
		if(base.isNil or: { base.isEmpty }) { base = "~/.local/state".standardizePath };
		^base +/+ "schelix";
	}

	// --- private -----------------------------------------------------------

	*prDef { |key, path, func|
		var def = OSCdef(key, { |msg, time, addr|
			// msg: [path, id, token, ...]
			if(this.prAllowed(msg, addr)) {
				func.value(msg[1], msg, addr);
			} {
				if(verbose) { "Schelix: rejected % from %".format(path, addr).warn };
			};
		}, path);
		// permanent: survive Cmd-. (CmdPeriod would otherwise remove responders)
		def.permanent = true;
	}

	*prAllowed { |msg, addr|
		^token.notNil and: { addr.ip == "127.0.0.1" } and: { msg.size >= 3 }
			and: { msg[2].asString == token };
	}

	*prEval { |id, path, code, addr|
		code = this.prDecode(code);
		path = path.asString;
		{
			var func, result, error, oldPath;
			oldPath = thisProcess.nowExecutingPath;
			if(path.notEmpty) { thisProcess.nowExecutingPath = path };
			func = thisProcess.interpreter.compile(code);
			if(func.isNil) {
				// sclang already posted the parse error to the post window
				this.prReply(addr, id, "parse_error", "");
			} {
				error = nil;
				result = func.try { |e| error = e };
				if(error.notNil) {
					error.reportError;
					this.prReply(addr, id, "runtime_error", this.prErrorString(error));
				} {
					"-> ".post; result.postln;
					this.prReply(addr, id, "ok", this.prResultString(result));
				};
			};
			thisProcess.nowExecutingPath = oldPath;
		}.defer;
	}

	*prDecode { |code|
		// code arrives as an OSC blob (Int8Array) to avoid symbol conversion and
		// keep UTF-8 bytes intact; strings are accepted too
		if(code.isKindOf(RawArray) and: { code.isString.not }) {
			^String.newFrom(code.collect { |b| (b & 255).asAscii });
		};
		^code.asString;
	}

	*prErrorString { |error|
		var str = error.errorString;
		if(str.beginsWith("ERROR: ")) { str = str.copyToEnd(7) };
		// like the post window: show what the message was sent to
		if(error.isKindOf(MethodError)) {
			str = str ++ "\nRECEIVER: " ++ this.prKeep(error.receiver.asString, 200);
			if(error.isKindOf(DoesNotUnderstandError) and: { error.args.notEmpty }) {
				str = str ++ "\nARGS: " ++ this.prKeep(error.args.asString, 200);
			};
		};
		^this.prKeep(str, 4000);
	}

	*prResultString { |result|
		^this.prKeep(result.asString, maxResultLength);
	}

	// at most n bytes, never cutting a UTF-8 sequence in half
	*prKeep { |str, n|
		var i = n;
		if(str.size <= n) { ^str };
		// str[i] is the first byte dropped; back up while it continues a sequence
		while { i > 0 and: { (str[i].ascii & 0xC0) == 0x80 } } { i = i - 1 };
		^str.keep(i) ++ " ...";
	}

	*prReply { |addr, id, status, payload|
		payload = payload.asString;
		// a blob, not an OSC string, carries any bytes. But not an empty one:
		// sclang then mis-encodes the message (the string before it is cut).
		payload = if(payload.isEmpty) { "" } { Int8Array.newFrom(payload.ascii) };
		addr.sendMsg('/schelix/reply', id, status, payload);
	}

	*prWriteState {
		var dir = this.stateDir, file, tmp;
		token = this.prMakeToken;
		statePath = dir +/+ "state";
		tmp = statePath ++ ".tmp";
		// create dir + file with restrictive permissions before writing the token
		("umask 077 && mkdir -p % && rm -f % && : > %"
			.format(dir.shellQuote, tmp.shellQuote, tmp.shellQuote)).systemCmd;
		file = File(tmp, "w");
		if(file.isOpen.not) {
			"Schelix: could not write %".format(tmp).warn;
			^this;
		};
		file.write("% %\n".format(NetAddr.langPort, token));
		file.close;
		// atomic replace, so readers never see a half-written file
		("mv -f % %".format(tmp.shellQuote, statePath.shellQuote)).systemCmd;
	}

	// only if the file is still ours: another sclang may have started since
	*prRemoveState {
		var file, contents;
		if(token.isNil or: { statePath.isNil } or: { File.exists(statePath).not }) { ^this };
		file = File(statePath, "r");
		if(file.isOpen.not) { ^this };
		contents = file.readAllString;
		file.close;
		if(contents.split($ ).last.stripWhiteSpace == token) { File.delete(statePath) };
	}

	*prMakeToken {
		var hex = "od -An -N16 -tx1 /dev/urandom 2>/dev/null".unixCmdGetStdOut;
		hex = hex.select { |c| c.isAlphaNum };
		if(hex.size < 32) {
			// fallback without /dev/urandom: a Routine with its own time-seeded
			// RNG, so the interpreter's random state is left alone
			hex = Routine { 32.collect { "0123456789abcdef".choose }.join.yield };
			hex.randSeed = (Date.getDate.rawSeconds * 1000).asInteger;
			hex = hex.next;
		};
		^hex;
	}
}
