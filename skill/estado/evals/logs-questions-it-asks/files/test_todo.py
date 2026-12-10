import io, os, tempfile, unittest
from contextlib import redirect_stdout
import todo

class TodoTest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp(); self.old = os.getcwd(); os.chdir(self.dir)
    def tearDown(self):
        os.chdir(self.old)
    def test_add_and_list(self):
        todo.cmd_add("buy milk")
        out = io.StringIO()
        with redirect_stdout(out):
            todo.cmd_list()
        self.assertEqual(out.getvalue(), "1. [ ] buy milk\n")

if __name__ == "__main__":
    unittest.main()
