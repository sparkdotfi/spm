// SPDX-License-Identifier: MIT
pragma solidity ^0.8.0;

// import "line-comment.sol";
/* import "block-comment.sol"; */
/*
 * import "multi-line-block.sol";
 */
/// @notice don't import "natspec.sol" — it's not real
/** @dev import 'natspec-block.sol' */
import "after-comments.sol"; // import "trailing-comment.sol";
import /* inline */ "inline-comment.sol";
import {X} /* from "decoy.sol" */ from "real-after-decoy.sol";

contract Strings {
    string constant URL = "http://example.com/import \"quoted.sol\";";
    string constant SINGLE = 'it''s import "single.sol"';
    string constant UNI = unicode"import “unicode.sol” 🙂";
    bytes constant HEX = hex"696d706f7274";
    uint256 imported = 1;
    uint256 importX = 2;
    function f() external pure returns (uint256 r) {
        assembly { r := 1 } // import "assembly-comment.sol";
    }
}

import "after-contract.sol";
