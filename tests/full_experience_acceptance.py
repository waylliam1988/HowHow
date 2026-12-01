"""Run the complete integration suite or select individual cases."""
import unittest

from experience_cases.git_review import GitReview
from experience_cases.sessions import Sessions
from experience_cases.models_and_trajectory import ModelsAndTrajectory
from experience_cases.questions_and_queue import QuestionsAndQueue
from experience_cases.terminal_and_approval import TerminalAndApproval
from experience_cases.files_and_archive import FilesAndArchive


if __name__ == "__main__":
    unittest.main(verbosity=2)
