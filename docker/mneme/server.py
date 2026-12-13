"""mneme: Mneme Embedding, Myriad's memory recall model (EmbeddingGemma 2, fine-tuned), served beside the site, on the host's CPU.

OpenAI-shaped `POST /v1/embeddings`; no key, so listen only where the site alone can reach it (127.0.0.1, or a
private Docker network). The training prefixes are added here and nowhere else:
  model "<NAME>#q"  -> "task: search result | query: " + text   (what someone asked)
  model "<NAME>#d"  -> "title: none | text: " + text             (a memory or a chat line, to keep)
Any other model name is refused (no suffix, another base name, a doubled suffix), so a client that does not know the
prefixes cannot write vectors under this model's name.

One compute thread. Questions (#q) always go before keeping (#d); keeping is cut into pieces of at most PIECE_TOKENS
tokens, so a question waits at most for one piece. A request whose waiting time has run out is dropped where it stands.

Environment:
  MNEME_MODEL_DIR   saved SentenceTransformer directory
  MNEME_NAME        model name the site uses (e.g. mneme-embedding-v1); must change whenever weights or prefixes change
  MNEME_SHA256      sha256 of MNEME_MODEL_DIR/model.safetensors (refuses to start on mismatch)
  MNEME_HF_REPO, MNEME_HF_REVISION
                   download the model files of that Hugging Face repository at that revision (a commit hash) into
                   MNEME_MODEL_DIR until a download of that revision has finished there; the sha256 check above
                   still decides. Without them, MNEME_MODEL_DIR must already hold the model
  MNEME_HOST        default 127.0.0.1 (0.0.0.0 only inside a container on a private network)
  MNEME_PORT        default 1107
  MNEME_PIECE_TOKENS  default 320 (one full-length text: about 0.25 s on an Apple M-series CPU)
  MNEME_SELFCHECK   default selfcheck.json beside this file
Self-check: three fixed sentences and their vectors, for MNEME_NAME. Written once with
`python server.py --write-selfcheck`; on every start the vectors must come out the same (cosine >= 0.9999).
"""
import copy
import hashlib
import heapq
import itertools
import json
import os
import socketserver
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import torch
from sentence_transformers import SentenceTransformer

QUERY_PREFIX = "task: search result | query: "
DOCUMENT_PREFIX = "title: none | text: "
PREFIX = {"q": QUERY_PREFIX, "d": DOCUMENT_PREFIX}
HERE = os.path.dirname(os.path.abspath(__file__))
SELFCHECK = os.environ.get("MNEME_SELFCHECK") or os.path.join(HERE, "selfcheck.json")
SELFCHECK_TEXTS = [
    ("q", "上个月我买了几盆植物？"),
    ("d", "她说周末去花市买了一盆白掌，放在书房窗台上。"),
    ("d", "He mentioned his sister is moving to Osaka next spring."),
]
# How long a request may wait in all, a little past what the site's client waits (2 s for a question; 30 s for
# memories, 60 s for chat lines): past this the client has gone, so the rest is not worked out.
GIVE_UP_AFTER = {"q": 3.0, "d": 65.0}
MAX_INPUTS = 256
MAX_BODY = 8 * 1024 * 1024

NAME = os.environ.get("MNEME_NAME", "")
MODEL_DIR = os.environ.get("MNEME_MODEL_DIR", "")
HOST = os.environ.get("MNEME_HOST", "127.0.0.1")
PORT = int(os.environ.get("MNEME_PORT", "1107"))
PIECE_TOKENS = int(os.environ.get("MNEME_PIECE_TOKENS", "320"))


def log(*a):
    print(time.strftime("%Y-%m-%d %H:%M:%S"), *a, file=sys.stderr, flush=True)


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


# The files the model needs; nothing else in the repository is downloaded.
MODEL_FILES = ["model.safetensors", "config.json", "modules.json", "sentence_bert_config.json",
               "config_sentence_transformers.json", "tokenizer.json", "tokenizer_config.json", "processor_config.json",
               "chat_template.jinja", "1_Pooling/config.json", "2_Normalize/config.json"]
DOWNLOADED = ".mneme-downloaded"


def downloaded():
    """The revision whose download finished in MNEME_MODEL_DIR, or ""."""
    try:
        with open(os.path.join(MODEL_DIR, DOWNLOADED)) as marker:
            return marker.read().strip()
    except OSError:
        return ""


def fetch():
    """First start: the weights from Hugging Face, at a fixed revision, into MNEME_MODEL_DIR."""
    repo = os.environ.get("MNEME_HF_REPO", "")
    revision = os.environ.get("MNEME_HF_REVISION", "")
    if not repo or not revision:
        sys.exit(f"nothing to load in {MODEL_DIR}: set both MNEME_HF_REPO and MNEME_HF_REVISION to download it")
    from huggingface_hub import snapshot_download

    log(f"downloading {repo}@{revision} into {MODEL_DIR}")
    snapshot_download(repo_id=repo, revision=revision, local_dir=MODEL_DIR, allow_patterns=MODEL_FILES)
    # Only now is the folder whole: a download cut off part-way, or of another revision, is fetched again.
    with open(os.path.join(MODEL_DIR, DOWNLOADED), "w") as marker:
        marker.write(revision)
    log("downloaded")


def load():
    if not NAME or not MODEL_DIR:
        sys.exit("MNEME_NAME and MNEME_MODEL_DIR are required")
    want = os.environ.get("MNEME_SHA256", "")
    if not want:
        sys.exit("MNEME_SHA256 is required")
    if os.environ.get("MNEME_HF_REPO") and downloaded() != os.environ.get("MNEME_HF_REVISION", ""):
        fetch()
    elif not os.path.exists(os.path.join(MODEL_DIR, "model.safetensors")):
        fetch()
    got = sha256(os.path.join(MODEL_DIR, "model.safetensors"))
    if want != got:
        sys.exit(f"weights sha256 {got} is not MNEME_SHA256 {want or '(unset)'}")
    torch.set_grad_enabled(False)
    model = SentenceTransformer(
        MODEL_DIR,
        device="cpu",
        model_kwargs={"torch_dtype": torch.float32},
        config_kwargs={"vision_config": None, "audio_config": None},
    )
    # The prefixes are added by hand above; the saved prompts must never add a second one.
    model.default_prompt_name = None
    model.eval()
    return model


def encode(model, kind, texts):
    vectors = model.encode(
        [PREFIX[kind] + t for t in texts],
        prompt=None,
        prompt_name=None,
        normalize_embeddings=True,
        convert_to_numpy=True,
        batch_size=16,
    )
    return [v.astype("float32").tolist() for v in vectors]


def selfcheck(model, write=False):
    vectors = [encode(model, kind, [text])[0] for kind, text in SELFCHECK_TEXTS]
    if write:
        with open(SELFCHECK, "w") as f:
            json.dump({"name": NAME, "vectors": vectors}, f)
        log("selfcheck written")
        return
    saved = json.load(open(SELFCHECK))
    if saved["name"] != NAME:
        sys.exit(f"selfcheck.json is for {saved['name']}, not {NAME}")
    for got, want in zip(vectors, saved["vectors"]):
        cosine = sum(a * b for a, b in zip(got, want))
        if cosine < 0.9999:
            sys.exit(f"selfcheck failed: cosine {cosine:.6f}")
    log("selfcheck passed")


class Job:
    """One request: its texts, cut into pieces; the vectors as they come."""

    def __init__(self, kind, texts):
        self.kind = kind
        self.texts = texts
        self.vectors = [None] * len(texts)
        self.left = 0
        self.done = threading.Event()
        self.given_up = False
        self.error = None
        self.tokens = 0


class Worker:
    """The one compute thread: questions first, then keeping, a piece at a time."""

    def __init__(self, model):
        self.model = model
        # Counting runs in the request threads; the compute thread's tokenizer changes its truncation and padding
        # settings on every call, so sharing one would clash ("Already borrowed").
        self.counter = copy.deepcopy(model.tokenizer)
        self.queue = []
        self.order = itertools.count()
        self.lock = threading.Condition()
        threading.Thread(target=self.run, daemon=True).start()

    def count(self, texts):
        return [len(ids) for ids in self.counter(texts, add_special_tokens=True)["input_ids"]]

    def submit(self, job):
        # The model reads at most max_seq_length tokens of a text (320; the rest is cut, as in training and in
        # every evaluation), so that is all a long text costs.
        cap = self.model.max_seq_length
        lengths = [min(n, cap) for n in self.count([PREFIX[job.kind] + t for t in job.texts])]
        job.tokens = sum(lengths)
        pieces, piece, size = [], [], 0
        for i, n in enumerate(lengths):
            if piece and size + n > PIECE_TOKENS:
                pieces.append(piece)
                piece, size = [], 0
            piece.append(i)
            size += n
        if piece:
            pieces.append(piece)
        job.left = len(pieces)
        priority = 0 if job.kind == "q" else 1
        with self.lock:
            for piece in pieces:
                heapq.heappush(self.queue, (priority, next(self.order), job, piece))
            self.lock.notify()

    def run(self):
        while True:
            with self.lock:
                while not self.queue:
                    self.lock.wait()
                _, _, job, piece = heapq.heappop(self.queue)
            if job.given_up or job.error:
                continue
            try:
                vectors = encode(self.model, job.kind, [job.texts[i] for i in piece])
                for i, v in zip(piece, vectors):
                    job.vectors[i] = v
            except Exception as error:  # noqa: BLE001 - reported to the client
                job.error = repr(error)
                job.done.set()
                continue
            job.left -= 1
            if job.left == 0:
                job.done.set()


WORKER = None


class Server(ThreadingHTTPServer):
    """No reverse lookup of our own address at start (http.server's getfqdn hangs when DNS does)."""

    daemon_threads = True

    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = 120  # an idle kept-alive connection does not hold a thread for ever

    def log_message(self, fmt, *args):
        pass

    def reply(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def refuse(self, status, message):
        # The body may not have been read; on a kept-alive connection it would be taken for the next request.
        self.close_connection = True
        self.reply(status, {"error": {"message": message, "type": "invalid_request_error"}})

    def do_GET(self):
        if self.path.rstrip("/") in ("/health", "/v1/models"):
            return self.reply(200, {"object": "list", "data": [{"id": f"{NAME}#q"}, {"id": f"{NAME}#d"}]})
        self.refuse(404, "not found")

    def do_POST(self):
        if self.path.rstrip("/") not in ("/v1/embeddings", "/embeddings"):
            return self.refuse(404, "not found")
        try:
            length = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            return self.refuse(400, "bad Content-Length")
        if length <= 0 or length > MAX_BODY:
            return self.refuse(413, "body missing or too large")
        try:
            body = json.loads(self.rfile.read(length))
        except ValueError:
            return self.refuse(400, "body is not JSON")
        model = body.get("model")
        base, _, kind = (model or "").rpartition("#")
        if base != NAME or kind not in PREFIX:
            return self.refuse(400, f"model must be {NAME}#q or {NAME}#d, not {model!r}")
        texts = body.get("input")
        if isinstance(texts, str):
            texts = [texts]
        if not isinstance(texts, list) or not texts or len(texts) > MAX_INPUTS or not all(isinstance(t, str) for t in texts):
            return self.refuse(400, f"input must be a string or 1..{MAX_INPUTS} strings")
        if body.get("encoding_format", "float") != "float":
            return self.refuse(400, "only encoding_format float")
        job = Job(kind, texts)
        started = time.monotonic()
        WORKER.submit(job)
        if not job.done.wait(GIVE_UP_AFTER[kind]):
            job.given_up = True
            log(f"gave up {kind} n={len(texts)} tokens={job.tokens} after {time.monotonic() - started:.1f}s")
            return self.refuse(503, "gave up waiting")
        if job.error:
            return self.refuse(500, job.error)
        took = time.monotonic() - started
        if kind == "q" and took > 0.5 or took > 10:
            log(f"slow {kind} n={len(texts)} tokens={job.tokens} {took:.2f}s")
        self.reply(200, {
            "object": "list",
            "model": model,
            "data": [{"object": "embedding", "index": i, "embedding": v} for i, v in enumerate(job.vectors)],
            "usage": {"prompt_tokens": job.tokens, "total_tokens": job.tokens},
        })


def main():
    global WORKER
    model = load()
    if "--write-selfcheck" in sys.argv:
        return selfcheck(model, write=True)
    selfcheck(model)
    WORKER = Worker(model)
    server = Server((HOST, PORT), Handler)
    log(f"serving {NAME} on {HOST}:{PORT}, pieces of {PIECE_TOKENS} tokens")
    server.serve_forever()


if __name__ == "__main__":
    main()
