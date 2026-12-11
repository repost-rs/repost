// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

// Local-only test token. Missing allowance and other unused ERC-20 methods by design.
contract SmokeToken {
    uint8 public constant decimals = 6;
    mapping(address => uint256) public balanceOf;
    event Transfer(address indexed from, address indexed to, uint256 value);

    constructor() {
        balanceOf[msg.sender] = 1_000_000_000_000; // One million tokens, in base units.
        emit Transfer(address(0), msg.sender, balanceOf[msg.sender]);
    }

    function transfer(address to, uint256 amount) external returns (bool) {
        balanceOf[msg.sender] -= amount;
        balanceOf[to] += amount;
        emit Transfer(msg.sender, to, amount);
        return true;
    }
}
