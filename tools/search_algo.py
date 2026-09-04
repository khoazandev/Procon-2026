"""
Search Algorithm Knowledge Engine
Integrated with TheAlgorithms repository (1,100+ algorithms)
Features:
- Vector Semantic Search (BM25 + TF-IDF + PyTorch Cosine Similarity)
- Fast Regex / Ripgrep Search with Context Snippets
- Time & Space Complexity Extraction
- Code & Function Signature Retrieval
- Category Filtering and Statistics
"""

import os
import sys
import re
import math
import pickle
import argparse
from pathlib import Path
from typing import List, Dict, Any, Optional, Tuple

import numpy as np

# Try importing torch if available for GPU/tensor acceleration
try:
    import torch
    HAS_TORCH = True
except ImportError:
    HAS_TORCH = False

# Configure UTF-8 for console output on Windows
if sys.platform == "win32":
    try:
        sys.stdout.reconfigure(encoding="utf-8")
        sys.stderr.reconfigure(encoding="utf-8")
    except Exception:
        pass

DATA_DIR = Path(r"C:\Users\Lenovo\.gemini\config\skills\search-algorithm-knowledge\data\TheAlgorithms-Python")
CACHE_DIR = Path(r"C:\Users\Lenovo\.gemini\config\skills\search-algorithm-knowledge\cache")
INDEX_FILE = CACHE_DIR / "algo_index.pkl"


class AlgorithmEntry:
    def __init__(
        self,
        rel_path: str,
        category: str,
        name: str,
        docstring: str,
        complexity: str,
        functions: List[str],
        classes: List[str],
        tokens: List[str],
        abs_path: str,
    ):
        self.rel_path = rel_path
        self.category = category
        self.name = name
        self.docstring = docstring
        self.complexity = complexity
        self.functions = functions
        self.classes = classes
        self.tokens = tokens
        self.abs_path = abs_path

    def to_dict(self) -> Dict[str, Any]:
        return {
            "rel_path": self.rel_path,
            "category": self.category,
            "name": self.name,
            "docstring": self.docstring,
            "complexity": self.complexity,
            "functions": self.functions,
            "classes": self.classes,
            "abs_path": self.abs_path,
        }


class AlgorithmKnowledgeBase:
    def __init__(self, data_dir: Optional[Path] = None):
        self.data_dir = data_dir or DATA_DIR
        self.entries: List[AlgorithmEntry] = []
        self.vocab: Dict[str, int] = {}
        self.idf: np.ndarray = np.array([])
        self.tfidf_matrix: Optional[np.ndarray] = None
        self.torch_matrix = None
        self.doc_lengths: np.ndarray = np.array([])
        self.avg_doc_len: float = 0.0

        if INDEX_FILE.exists():
            try:
                self.load_index()
            except Exception as e:
                print(f"[!] Warning: Failed to load existing index ({e}). Rebuilding...")
                if self.data_dir.exists():
                    self.build_index()
        elif self.data_dir.exists():
            self.build_index()

    def _tokenize(self, text: str) -> List[str]:
        """Tokenize text into alphanumeric words and sub-words (snake_case / camelCase)."""
        s1 = re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", text)
        words = re.findall(r"[A-Za-z0-9_]{2,}", s1.lower())
        tokens = []
        for w in words:
            subwords = w.split("_")
            tokens.extend([sw for sw in subwords if len(sw) >= 2])
        return tokens

    def _extract_complexity(self, text: str) -> str:
        """Extract Big-O time and space complexity annotations from docstring/comments."""
        patterns = [
            r"Time Complexity\s*[:=\-]?\s*(O\([^\n\)]+\))",
            r"Space Complexity\s*[:=\-]?\s*(O\([^\n\)]+\))",
            r"Complexity\s*[:=\-]?\s*(O\([^\n\)]+\))",
            r"(?:running\s+time|runtime|time)\s*[:=\-]?\s*(O\([^\n\)]+\))",
            r"(O\([NnMKVE0-9\s\+\*\^\/\^log\.]+\))",
        ]
        found = []
        for p in patterns:
            matches = re.findall(p, text, re.IGNORECASE)
            for m in matches:
                m_str = m.strip()
                if m_str and m_str not in found:
                    found.append(m_str)
        if found:
            return ", ".join(found[:2])
        return "N/A"

    def build_index(self):
        """Scans the repository, extracts metadata, builds TF-IDF & BM25 index."""
        if not self.data_dir.exists():
            raise FileNotFoundError(f"TheAlgorithms directory not found at: {self.data_dir}")

        print(f"[*] Indexing algorithms from {self.data_dir}...")
        entries = []
        py_files = []
        for root, dirs, files in os.walk(self.data_dir):
            dirs[:] = [d for d in dirs if not d.startswith(".") and d not in ("__pycache__", "build", "dist")]
            for f in files:
                if f.endswith(".py") and not f.startswith("__"):
                    py_files.append(Path(root) / f)

        for filepath in py_files:
            try:
                rel_path = filepath.relative_to(self.data_dir).as_posix()
                parts = rel_path.split("/")
                category = parts[0] if len(parts) > 1 else "misc"
                stem = filepath.stem

                with open(filepath, "r", encoding="utf-8", errors="ignore") as f:
                    content = f.read()

                # Extract docstring
                doc_match = re.search(r'^[ \t]*"""(.*?)"""', content, re.DOTALL | re.MULTILINE)
                docstring = doc_match.group(1).strip() if doc_match else ""

                # Extract function definitions
                functions = re.findall(r"^[ \t]*def\s+([A-Za-z0-9_]+)\s*\((.*?)\)", content, re.MULTILINE)
                func_names = [fn[0] for fn in functions if not fn[0].startswith("__")]

                # Extract class definitions
                classes = re.findall(r"^[ \t]*class\s+([A-Za-z0-9_]+)", content, re.MULTILINE)

                # Extract complexity
                complexity = self._extract_complexity(docstring + "\n" + content[:2000])

                name_human = stem.replace("_", " ").title()
                weighted_text = (
                    (name_human + " ") * 3
                    + (category + " ") * 2
                    + " ".join(func_names) * 2
                    + " ".join(classes) * 2
                    + " " + docstring
                )
                tokens = self._tokenize(weighted_text)

                entry = AlgorithmEntry(
                    rel_path=rel_path,
                    category=category,
                    name=name_human,
                    docstring=docstring[:600],
                    complexity=complexity,
                    functions=func_names[:8],
                    classes=classes[:4],
                    tokens=tokens,
                    abs_path=str(filepath),
                )
                entries.append(entry)
            except Exception:
                continue

        self.entries = entries

        # Build vocabulary & IDF
        df: Dict[str, int] = {}
        for entry in self.entries:
            seen_words = set(entry.tokens)
            for w in seen_words:
                df[w] = df.get(w, 0) + 1

        vocab = {}
        idx = 0
        for w, count in df.items():
            if count >= 1 and len(w) >= 2:
                vocab[w] = idx
                idx += 1

        self.vocab = vocab
        N = len(self.entries)
        idf_vals = np.zeros(len(vocab), dtype=np.float32)
        for w, v_idx in vocab.items():
            n = df[w]
            idf_vals[v_idx] = math.log(1.0 + (N - n + 0.5) / (n + 0.5))
        self.idf = idf_vals

        num_docs = len(self.entries)
        vocab_size = len(vocab)
        tfidf_mat = np.zeros((num_docs, vocab_size), dtype=np.float32)
        doc_lens = np.zeros(num_docs, dtype=np.float32)

        for i, entry in enumerate(self.entries):
            doc_lens[i] = len(entry.tokens)
            t_counts: Dict[int, int] = {}
            for t in entry.tokens:
                if t in vocab:
                    v_idx = vocab[t]
                    t_counts[v_idx] = t_counts.get(v_idx, 0) + 1

            for v_idx, count in t_counts.items():
                tf = 1.0 + math.log(count)
                tfidf_mat[i, v_idx] = tf * self.idf[v_idx]

            norm = np.linalg.norm(tfidf_mat[i])
            if norm > 1e-6:
                tfidf_mat[i] /= norm

        self.tfidf_matrix = tfidf_mat
        self.doc_lengths = doc_lens
        self.avg_doc_len = float(np.mean(doc_lens)) if len(doc_lens) > 0 else 1.0

        if HAS_TORCH:
            self.torch_matrix = torch.from_numpy(self.tfidf_matrix)

        self.save_index()
        print(f"[OK] Indexed {len(self.entries)} algorithms across {len(set(e.category for e in self.entries))} categories!")

    def save_index(self):
        """Save index to cache file."""
        CACHE_DIR.mkdir(parents=True, exist_ok=True)
        data = {
            "entries": self.entries,
            "vocab": self.vocab,
            "idf": self.idf,
            "tfidf_matrix": self.tfidf_matrix,
            "doc_lengths": self.doc_lengths,
            "avg_doc_len": self.avg_doc_len,
        }
        with open(INDEX_FILE, "wb") as f:
            pickle.dump(data, f, protocol=pickle.HIGHEST_PROTOCOL)

    def load_index(self):
        """Load index from cache file."""
        with open(INDEX_FILE, "rb") as f:
            data = pickle.load(f)
        self.entries = data["entries"]
        self.vocab = data["vocab"]
        self.idf = data["idf"]
        self.tfidf_matrix = data["tfidf_matrix"]
        self.doc_lengths = data["doc_lengths"]
        self.avg_doc_len = data["avg_doc_len"]
        if HAS_TORCH and self.tfidf_matrix is not None:
            self.torch_matrix = torch.from_numpy(self.tfidf_matrix)

    def search_vector(
        self,
        query: str,
        category: Optional[str] = None,
        top_k: int = 10,
        bm25_k1: float = 1.5,
        bm25_b: float = 0.75,
    ) -> List[Tuple[AlgorithmEntry, float]]:
        """
        Hybrid Vector Search: BM25 Lexical + TF-IDF / Cosine Similarity.
        """
        q_tokens = self._tokenize(query)
        if not q_tokens or self.tfidf_matrix is None:
            return []

        q_indices = [self.vocab[t] for t in q_tokens if t in self.vocab]
        if not q_indices:
            return self._fallback_keyword_search(query, category, top_k)

        # Query vector
        q_vec = np.zeros(len(self.vocab), dtype=np.float32)
        for idx in q_indices:
            q_vec[idx] += 1.0
        for idx in set(q_indices):
            q_vec[idx] = (1.0 + math.log(q_vec[idx])) * self.idf[idx]
        q_norm = np.linalg.norm(q_vec)
        if q_norm > 1e-6:
            q_vec /= q_norm

        if HAS_TORCH and self.torch_matrix is not None:
            q_tensor = torch.from_numpy(q_vec).unsqueeze(1)
            cosine_scores = torch.mm(self.torch_matrix, q_tensor).squeeze(1).numpy()
        else:
            cosine_scores = np.dot(self.tfidf_matrix, q_vec)

        # BM25 scores
        bm25_scores = np.zeros(len(self.entries), dtype=np.float32)
        for term in set(q_tokens):
            if term not in self.vocab:
                continue
            t_idx = self.vocab[term]
            term_idf = self.idf[t_idx]
            for doc_i, entry in enumerate(self.entries):
                f_count = sum(1 for tok in entry.tokens if tok == term)
                if f_count > 0:
                    denom = f_count + bm25_k1 * (1.0 - bm25_b + bm25_b * (self.doc_lengths[doc_i] / (self.avg_doc_len + 1e-6)))
                    bm25_scores[doc_i] += term_idf * (f_count * (bm25_k1 + 1.0)) / denom

        max_bm25 = np.max(bm25_scores) if len(bm25_scores) > 0 else 1.0
        if max_bm25 > 0:
            bm25_scores /= max_bm25

        combined_scores = 0.6 * bm25_scores + 0.4 * cosine_scores
        ranked_indices = np.argsort(-combined_scores)

        results = []
        for idx in ranked_indices:
            score = float(combined_scores[idx])
            if score <= 0.04:
                break
            entry = self.entries[idx]
            if category and entry.category.lower() != category.lower():
                continue
            results.append((entry, score))
            if len(results) >= top_k:
                break

        return results

    def _fallback_keyword_search(
        self, query: str, category: Optional[str] = None, top_k: int = 10
    ) -> List[Tuple[AlgorithmEntry, float]]:
        q_low = query.lower()
        results = []
        for entry in self.entries:
            if category and entry.category.lower() != category.lower():
                continue
            score = 0.0
            if q_low in entry.name.lower():
                score += 1.0
            if q_low in entry.rel_path.lower():
                score += 0.8
            if q_low in entry.docstring.lower():
                score += 0.5
            if score > 0:
                results.append((entry, score))
        results.sort(key=lambda x: x[1], reverse=True)
        return results[:top_k]

    def search_grep(
        self,
        pattern: str,
        category: Optional[str] = None,
        is_regex: bool = False,
        max_matches: int = 15,
        context_lines: int = 2,
    ) -> List[Dict[str, Any]]:
        """Fast regex or literal pattern search across all algorithm source files."""
        results = []
        flags = re.IGNORECASE
        try:
            compiled = re.compile(pattern if is_regex else re.escape(pattern), flags)
        except re.error as e:
            return [{"error": f"Invalid regex pattern: {e}"}]

        for entry in self.entries:
            if category and entry.category.lower() != category.lower():
                continue

            try:
                with open(entry.abs_path, "r", encoding="utf-8", errors="ignore") as f:
                    lines = f.readlines()
            except Exception:
                continue

            matches_in_file = []
            for i, line in enumerate(lines):
                if compiled.search(line):
                    start = max(0, i - context_lines)
                    end = min(len(lines), i + context_lines + 1)
                    snippet = [
                        (j + 1, lines[j].rstrip("\r\n"), j == i)
                        for j in range(start, end)
                    ]
                    matches_in_file.append({
                        "line_num": i + 1,
                        "line_content": line.rstrip("\r\n"),
                        "snippet": snippet,
                    })
                    if len(matches_in_file) >= 3:
                        break

            if matches_in_file:
                results.append({
                    "entry": entry.to_dict(),
                    "matches": matches_in_file,
                })
                if len(results) >= max_matches:
                    break

        return results

    def get_code(self, rel_path_or_name: str, clean_core: bool = False) -> Dict[str, Any]:
        """Retrieves full code or clean core implementation without doctest/CLI."""
        target = None
        for entry in self.entries:
            if (
                entry.rel_path.lower() == rel_path_or_name.lower()
                or entry.rel_path.lower().endswith(rel_path_or_name.lower())
                or entry.name.lower() == rel_path_or_name.lower()
            ):
                target = entry
                break

        if not target:
            matches = self.search_vector(rel_path_or_name, top_k=1)
            if matches:
                target = matches[0][0]

        if not target:
            return {"error": f"Algorithm '{rel_path_or_name}' not found."}

        with open(target.abs_path, "r", encoding="utf-8", errors="ignore") as f:
            full_code = f.read()

        if clean_core:
            code_lines = full_code.split("\n")
            cleaned_lines = []
            for line in code_lines:
                if re.match(r'^[ \t]*if\s+__name__\s*==\s*[\'"]__main__[\'"]\s*:', line):
                    break
                cleaned_lines.append(line)
            code_to_return = "\n".join(cleaned_lines).strip()
        else:
            code_to_return = full_code

        return {
            "name": target.name,
            "category": target.category,
            "rel_path": target.rel_path,
            "abs_path": target.abs_path,
            "complexity": target.complexity,
            "docstring": target.docstring,
            "functions": target.functions,
            "classes": target.classes,
            "code": code_to_return,
        }

    def list_categories(self) -> Dict[str, int]:
        """Returns categories with algorithm count."""
        cats: Dict[str, int] = {}
        for entry in self.entries:
            cats[entry.category] = cats.get(entry.category, 0) + 1
        return dict(sorted(cats.items(), key=lambda x: x[1], reverse=True))


_KB_INSTANCE = None

def get_kb() -> AlgorithmKnowledgeBase:
    global _KB_INSTANCE
    if _KB_INSTANCE is None:
        _KB_INSTANCE = AlgorithmKnowledgeBase()
    return _KB_INSTANCE


def search_algorithm_knowledge(
    query: str,
    category: Optional[str] = None,
    top_k: int = 5,
    mode: str = "vector",
    is_regex: bool = False,
) -> Dict[str, Any]:
    """
    Public entry point for search_algorithm_knowledge.
    """
    kb = get_kb()
    if mode == "grep":
        results = kb.search_grep(pattern=query, category=category, is_regex=is_regex, max_matches=top_k)
        return {"mode": "grep", "query": query, "total_matches": len(results), "results": results}
    else:
        results = kb.search_vector(query=query, category=category, top_k=top_k)
        formatted = []
        for entry, score in results:
            formatted.append({
                "name": entry.name,
                "category": entry.category,
                "rel_path": entry.rel_path,
                "abs_path": entry.abs_path,
                "score": round(score, 4),
                "complexity": entry.complexity,
                "functions": entry.functions,
                "classes": entry.classes,
                "docstring": entry.docstring.split("\n")[0] if entry.docstring else "",
            })
        return {"mode": "vector", "query": query, "total_results": len(formatted), "results": formatted}


def main():
    parser = argparse.ArgumentParser(description="TheAlgorithms Knowledge Search Engine")
    parser.add_argument("query", nargs="?", default="", help="Search query or pattern")
    parser.add_argument("--category", "-c", help="Filter by category (e.g. graphs, dynamic_programming)")
    parser.add_argument("--mode", "-m", choices=["vector", "grep"], default="vector", help="Search mode")
    parser.add_argument("--grep", "-g", action="store_true", help="Shortcut for --mode grep")
    parser.add_argument("--regex", "-r", action="store_true", help="Treat query as regular expression in grep mode")
    parser.add_argument("--code", action="store_true", help="Show full code for top result or specified path")
    parser.add_argument("--clean", action="store_true", help="Show clean core code without test boilerplate")
    parser.add_argument("--top", "-k", type=int, default=5, help="Number of results to return")
    parser.add_argument("--categories", action="store_true", help="List all available categories")
    parser.add_argument("--reindex", action="store_true", help="Force rebuild the index")

    args = parser.parse_args()

    if args.reindex:
        kb = AlgorithmKnowledgeBase()
        kb.build_index()
        return

    kb = get_kb()

    if args.categories:
        cats = kb.list_categories()
        print("\n=== Algorithm Categories in TheAlgorithms ===")
        print(f"Total Categories: {len(cats)} | Total Algorithms: {len(kb.entries)}\n")
        for cat, count in cats.items():
            print(f"  - {cat:<28} : {count:>4} algorithms")
        return

    if not args.query:
        parser.print_help()
        return

    if args.code:
        info = kb.get_code(args.query, clean_core=args.clean)
        if "error" in info:
            print(f"[!] Error: {info['error']}")
            return
        print(f"\n=======================================================")
        print(f"Algorithm: {info['name']} ({info['category']})")
        print(f"Path: {info['rel_path']}")
        print(f"Complexity: {info['complexity']}")
        if info['docstring']:
            print(f"Docstring:\n{info['docstring']}")
        print(f"=======================================================\n")
        print(info['code'])
        return

    search_mode = "grep" if args.grep else args.mode

    if search_mode == "grep":
        results = kb.search_grep(args.query, category=args.category, is_regex=args.regex, max_matches=args.top)
        print(f"\n=== Grep Matches for '{args.query}' (Found in {len(results)} files) ===")
        for res in results:
            entry = res["entry"]
            print(f"\n📁 [{entry['category']}] {entry['name']} -> {entry['rel_path']}")
            for m in res["matches"]:
                print(f"   Line {m['line_num']}: {m['line_content']}")
                for num, line, is_target in m["snippet"]:
                    prefix = "  >> " if is_target else "     "
                    print(f"{prefix}{num:>4} | {line}")
    else:
        results = kb.search_vector(args.query, category=args.category, top_k=args.top)
        print(f"\n=== Vector Search Results for '{args.query}' ({len(results)} matches) ===")
        for i, (entry, score) in enumerate(results, 1):
            print(f"\n{i}. [{entry.category}] {entry.name} (Score: {score:.3f})")
            print(f"   File: {entry.rel_path}")
            if entry.complexity != "N/A":
                print(f"   Complexity: {entry.complexity}")
            if entry.functions:
                print(f"   Functions: {', '.join(entry.functions[:5])}")
            if entry.docstring:
                clean_doc = entry.docstring.split('\n')[0].strip()
                print(f"   Summary: {clean_doc}")


if __name__ == "__main__":
    main()
