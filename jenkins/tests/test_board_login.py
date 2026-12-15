import re
import unittest
from unittest.mock import Mock, patch

from board_flow import TerminalTimeoutError, check_login_tools


class BoardLoginTests(unittest.TestCase):
    def setUp(self):
        self.term = Mock()
        self.term.offset.return_value = 0
        self.term.wait_pattern.side_effect = lambda pattern, **kw: bool(
            re.search(pattern, self.term.tail_since(0))
        )

    def probe(self, *replies):
        self.term.tail_since.side_effect = lambda offset: replies[
            self.term.send.call_count - 1
        ]
        with (
            patch("board_flow.time.sleep"),
            patch(
                "board_flow.uuid.uuid4",
                side_effect=[Mock(hex="0c1b"), Mock(hex="abcd")],
            ),
        ):
            check_login_tools({"login_tools": ["gunzip"]}, self.term)

    def test_uart_overrun_retries_tool_probe_with_new_marker(self):
        self.probe(
            "ttyAMA1: 1 input overrun(s)\r\n/bin/sh: ec_HV_M_0c1b:0: not found\r\n",
            "__HV_M_0c1b:1\r\n__HV_M_abcd:0\r\n",
        )
        self.assertEqual(self.term.send.call_count, 2)
        self.term.send.assert_called_with(
            "command -v gunzip >/dev/null; echo __HV_M_abcd:$?"
        )

    def test_missing_tool_fails_without_retry(self):
        with self.assertRaises(SystemExit):
            self.probe("__HV_M_0c1b:1\r\n")
        self.term.send.assert_called_once()

    def test_marker_inside_shell_error_is_not_a_successful_receipt(self):
        with self.assertRaises(SystemExit):
            self.probe("/bin/sh: __HV_M_0c1b:0: not found\r\n", "__HV_M_abcd:1\r\n")
        self.assertEqual(self.term.send.call_count, 2)

    def test_missing_receipts_fail_after_one_retry(self):
        with self.assertRaises(TerminalTimeoutError):
            self.probe("", "__HV_M_0c1b:0\r\n")
        self.assertEqual(self.term.send.call_count, 2)
